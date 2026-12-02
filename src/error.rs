//! The errors of the commands, translated from the errors of the SDK with the
//! same messages and exit codes as the AWS CLI, and rendered in the formats of
//! `--cli-error-format`.

use std::fmt;
use std::process::ExitCode;

use aws_credential_types::provider::error::CredentialsError;
use aws_sdk_s3::config::http::HttpResponse;
use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_s3::operation::create_session::CreateSessionError;
use aws_sdk_sso::operation::get_role_credentials::GetRoleCredentialsError;
use aws_sdk_sts::operation::assume_role::AssumeRoleError;
use aws_sdk_sts::operation::assume_role_with_web_identity::AssumeRoleWithWebIdentityError;
use aws_smithy_runtime_api::box_error::BoxError;
use aws_smithy_runtime_api::client::result::ServiceError;

use crate::cli::ErrorFormat;
use crate::output::{table, yaml};
use crate::value::Value;

/// Exit code of the AWS CLI on parameter validation errors.
const EXIT_PARAM_VALIDATION: u8 = 252;
/// Exit code of the AWS CLI when credentials are not found.
const EXIT_NO_CREDENTIALS: u8 = 253;
/// Exit code of the AWS CLI on service errors.
const EXIT_SERVICE: u8 = 254;
/// Exit code of the AWS CLI on other errors.
const EXIT_GENERAL: u8 = 255;

#[derive(Debug)]
pub struct Error {
    code: u8,
    message: String,
    /// The code and the message of the error for the structured formats of
    /// `--cli-error-format`, which other errors are not formatted in.
    info: Option<ErrorInfo>,
}

#[derive(Debug)]
struct ErrorInfo {
    kind: ErrorKind,
    code: String,
    message: Option<String>,
}

/// The kinds of the errors of the handlers of the AWS CLI, which format the
/// errors in `--cli-error-format`.
#[derive(Debug, PartialEq, Eq)]
enum ErrorKind {
    ParamValidation,
    Client,
    NoCredentials,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_GENERAL,
            message: message.into(),
            info: None,
        }
    }

    /// Creates a parameter validation error, which the AWS CLI reports before
    /// sending any requests.
    pub fn param_validation(message: impl fmt::Display) -> Self {
        Self {
            code: EXIT_PARAM_VALIDATION,
            message: format!("An error occurred (ParamValidation): {message}"),
            info: Some(ErrorInfo {
                kind: ErrorKind::ParamValidation,
                code: "ParamValidation".to_owned(),
                message: Some(message.to_string()),
            }),
        }
    }

    /// Creates an error from an SDK error of the operation, using the same
    /// messages and exit codes as the AWS CLI.
    pub fn sdk<E>(operation: &str, err: SdkError<E, HttpResponse>) -> Self
    where
        E: ProvideErrorMetadata + std::error::Error + 'static,
    {
        if let Some(err) = credentials_service_error(&err) {
            return err;
        }
        let no_credentials = sources(&err).any(|err| {
            matches!(
                err.downcast_ref::<CredentialsError>(),
                Some(CredentialsError::CredentialsNotLoaded(_))
            )
        });
        match &err {
            SdkError::ServiceError(service_err) => Self::service(operation, service_err),
            // The message of the transfers is extended by the error handler of
            // the commands.
            _ if no_credentials => Self {
                code: EXIT_NO_CREDENTIALS,
                message: "Unable to locate credentials".to_owned(),
                info: Some(ErrorInfo {
                    kind: ErrorKind::NoCredentials,
                    code: "NoCredentials".to_owned(),
                    message: Some(
                        "Unable to locate credentials. \
                         You can configure credentials by running \"aws login\"."
                            .to_owned(),
                    ),
                }),
            },
            SdkError::DispatchFailure(failure)
                if failure.is_io() || failure.is_timeout() || is_closed(&err) =>
            {
                match find_source::<ConnectionError>(&err) {
                    Some(connection) => {
                        let tls = find_source::<rustls::Error>(&err);
                        match (&connection.proxy_url, tls) {
                            // The connections closed without the responses are
                            // reported as the failures of the proxies for the
                            // requests of HTTP forwarded by them.
                            (proxy_url, _) if is_closed(&err) => match proxy_url {
                                Some(proxy_url) if connection.url.starts_with("http://") => {
                                    Self::new(format!(
                                        "Failed to connect to proxy URL: \"{proxy_url}\""
                                    ))
                                }
                                _ => Self::new(format!(
                                    "Connection was closed before we received a valid \
                                     response from endpoint URL: \"{}\".",
                                    connection.url
                                )),
                            },
                            // The connections to the servers are made through
                            // the proxy, which the AWS CLI reports on the failures.
                            (Some(proxy_url), _)
                                if is_proxy_failure(&err, &connection.url, tls.is_some()) =>
                            {
                                Self::new(format!(
                                    "Failed to connect to proxy URL: \"{proxy_url}\""
                                ))
                            }
                            (_, Some(tls)) => Self::new(format!(
                                "SSL validation failed for {} {tls}",
                                connection.url
                            )),
                            _ => Self::new(
                                match find_source::<TimeoutError>(&err).map(|err| err.kind) {
                                    Some(Timeout::Connect) => format!(
                                        "Connect timeout on endpoint URL: \"{}\"",
                                        connection.url
                                    ),
                                    Some(Timeout::Read) => format!(
                                        "Read timeout on endpoint URL: \"{}\"",
                                        connection.url
                                    ),
                                    None => format!(
                                        "Could not connect to the endpoint URL: \"{}\"",
                                        connection.url
                                    ),
                                },
                            ),
                        }
                    }
                    None => Self::new(format!(
                        "Could not connect to the endpoint URL: {}",
                        Chain(&err)
                    )),
                }
            }
            // The innermost error describes the cause, e.g. an invalid
            // combination of the configurations to resolve the endpoint.
            _ => endpoint_error(&root_cause(&err).to_string()),
        }
    }

    /// Creates an error from a service error of the operation.
    fn service<E>(operation: &str, service_err: &ServiceError<E, HttpResponse>) -> Self
    where
        E: ProvideErrorMetadata,
    {
        let raw = service_err.raw();
        // The errors of the responses with the 200 status code are handled as
        // 500 errors like botocore.
        let status = match raw.status().as_u16() {
            200 => 500,
            status => status,
        };
        let inner = service_err.err();
        // The responses without the error codes, e.g. of HEAD requests or
        // whose bodies are not XML, are reported by the status code and the
        // reason phrase like botocore.
        let (code, message) = match inner.code() {
            Some(code) if !operation.starts_with("Head") => {
                (code.to_owned(), inner.message().map(str::to_owned))
            }
            _ => (status.to_string(), Some(reason_phrase(status).to_owned())),
        };
        let retries = raw
            .extension::<Retries>()
            .filter(|retries| retries.max_attempts_reached && retries.retries > 0)
            .filter(|_| is_retryable(status, &code))
            .map(|retries| format!(" (reached max retries: {})", retries.retries))
            .unwrap_or_default();
        Self {
            code: EXIT_SERVICE,
            message: format!(
                "An error occurred ({code}) when calling the {operation} operation{retries}: {}",
                message.as_deref().unwrap_or("Unknown")
            ),
            info: Some(ErrorInfo {
                kind: ErrorKind::Client,
                code,
                message,
            }),
        }
    }

    /// Creates an error of resolving the credentials of `aws login`, using the
    /// same messages as `LoginCredentialFetcher` of the AWS CLI where the error
    /// types of the SDK are private.
    pub fn login(session: &str, err: &(dyn std::error::Error + 'static)) -> Self {
        let mut source = Some(err);
        let mut messages = Vec::new();
        let mut not_found = false;
        while let Some(err) = source {
            if let Some(err) = err.downcast_ref::<std::io::Error>() {
                not_found |= err.kind() == std::io::ErrorKind::NotFound;
            }
            messages.push(err.to_string());
            source = err.source();
        }
        let has = |prefix: &str| messages.iter().any(|message| message.starts_with(prefix));
        let message = if not_found {
            format!(
                "Error loading login session token: Unable to load a existing login session \
                 for session {session}, Please reauthenticate with 'aws login'."
            )
        } else if has("missing field") || has("Expected field") {
            "Error loading login session token: Failed to load access token from token cache, \
             missing one or more required fields."
                .to_owned()
        } else if has("invalid JSON in cached Login token file") {
            // The AWS CLI reports the cache key on the invalid JSON.
            format!("'{}'", hex_sha256(session))
        } else {
            messages.pop().unwrap_or_default()
        };
        Self::new(message)
    }

    /// Renders the error for the standard error in the format, in the same way
    /// as the error handlers of the AWS CLI.
    pub fn render(&self, format: ErrorFormat, colored: bool) -> String {
        let plain = |message: &str| {
            let message = message.trim();
            if message.is_empty() {
                "\naws3: [ERROR]:\n".to_owned()
            } else {
                format!("\naws3: [ERROR]: {message}\n")
            }
        };
        let Some(info) = &self.info else {
            return plain(&self.message);
        };
        let (code, message) = (info.code.as_str(), info.message.as_deref());
        match format {
            ErrorFormat::Enhanced if info.kind == ErrorKind::NoCredentials => plain(&format!(
                "An error occurred ({code}): {}",
                message.unwrap_or(&self.message)
            )),
            ErrorFormat::Enhanced => plain(&self.message),
            // The legacy format omits the code except for the client errors.
            ErrorFormat::Legacy if info.kind == ErrorKind::Client => plain(&self.message),
            ErrorFormat::Legacy => plain(message.unwrap_or(&self.message)),
            ErrorFormat::Json => format_json(code, message),
            ErrorFormat::Yaml => format_yaml(code, message),
            ErrorFormat::Text => format_text(code, message),
            ErrorFormat::Table => format_table(code, message, table::terminal_width(), colored),
        }
    }

    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(self.code)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Self::new(err.to_string())
    }
}

/// The retries of a request, which is added to the extensions of the last
/// response to report the errors like `(reached max retries: 2)`.
#[derive(Debug, Clone, Copy)]
pub struct Retries {
    pub retries: u32,
    pub max_attempts_reached: bool,
}

/// The error of the connection of a request with its URL, which the AWS CLI
/// reports, e.g. `Could not connect to the endpoint URL: "https://..."`, and
/// the URL of the proxy of the request, e.g. `Failed to connect to proxy URL:
/// "http://..."`.
#[derive(Debug)]
pub struct ConnectionError {
    pub url: String,
    pub proxy_url: Option<String>,
    pub source: BoxError,
}

impl std::fmt::Display for ConnectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.source.fmt(f)
    }
}

impl std::error::Error for ConnectionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// The kinds of the timeouts of the requests, which the AWS CLI reports as
/// `ConnectTimeoutError` and `ReadTimeoutError` of botocore.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timeout {
    Connect,
    Read,
}

/// The timeout of a request with its kind, which the HTTP clients report in
/// place of their own errors of the timeouts.
#[derive(Debug)]
pub struct TimeoutError {
    pub kind: Timeout,
    pub source: BoxError,
}

impl std::fmt::Display for TimeoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.source.fmt(f)
    }
}

impl std::error::Error for TimeoutError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// Returns whether the SDK error is a service error with the error code.
pub fn has_error_code<E, R>(err: &SdkError<E, R>, code: &str) -> bool
where
    E: ProvideErrorMetadata,
{
    matches!(err, SdkError::ServiceError(err) if err.err().code() == Some(code))
}

/// Returns whether the SDK error is a service error with the status code.
pub fn has_status_code<E>(err: &SdkError<E, HttpResponse>, status: u16) -> bool {
    matches!(err, SdkError::ServiceError(err) if err.raw().status().as_u16() == status)
}

/// Returns whether the error is retried by the standard retry mode, like
/// `TransientRetryableChecker` and `ThrottledRetryableChecker` of botocore.
pub fn is_retryable(status: u16, code: &str) -> bool {
    matches!(status, 500 | 502 | 503 | 504)
        || matches!(
            code,
            "Throttling"
                | "ThrottlingException"
                | "ThrottledException"
                | "RequestThrottledException"
                | "TooManyRequestsException"
                | "ProvisionedThroughputExceededException"
                | "TransactionInProgressException"
                | "RequestLimitExceeded"
                | "BandwidthLimitExceeded"
                | "LimitExceededException"
                | "RequestThrottled"
                | "SlowDown"
                | "PriorRequestNotComplete"
                | "EC2ThrottledException"
                | "RequestTimeout"
                | "RequestTimeoutException"
        )
}

/// Returns the reason phrase of the status code, like `http.client.responses`
/// of Python.
fn reason_phrase(status: u16) -> &'static str {
    match status {
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a Teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        _ => "",
    }
}

/// Returns the SHA-256 digest of the value in lowercase hexadecimal digits.
pub fn hex_sha256(value: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    Sha256::digest(value)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Returns the service error of the requests of the credential providers,
/// e.g. `AssumeRole` of the profile with the role, and of the sessions of the
/// directory buckets, in the same way as the errors of the operations.
fn credentials_service_error(err: &(dyn std::error::Error + 'static)) -> Option<Error> {
    if let Some(SdkError::ServiceError(err)) =
        find_source::<SdkError<CreateSessionError, HttpResponse>>(err)
    {
        return Some(Error::service("CreateSession", err));
    }
    if let Some(SdkError::ServiceError(err)) =
        find_source::<SdkError<AssumeRoleError, HttpResponse>>(err)
    {
        return Some(Error::service("AssumeRole", err));
    }
    if let Some(SdkError::ServiceError(err)) =
        find_source::<SdkError<AssumeRoleWithWebIdentityError, HttpResponse>>(err)
    {
        return Some(Error::service("AssumeRoleWithWebIdentity", err));
    }
    if let Some(SdkError::ServiceError(err)) =
        find_source::<SdkError<GetRoleCredentialsError, HttpResponse>>(err)
    {
        // The AWS CLI asks to log in again on the session not valid.
        if let GetRoleCredentialsError::UnauthorizedException(_) = err.err() {
            return Some(Error::new(
                "The SSO session associated with this profile has expired or is otherwise \
                 invalid. To refresh this SSO session run aws sso login with the corresponding \
                 profile.",
            ));
        }
        return Some(Error::service("GetRoleCredentials", err));
    }
    None
}

/// Translates the error of resolving the endpoint in the same way as
/// `ruleset_error_to_botocore_exception` of the AWS CLI.
fn endpoint_error(message: &str) -> Error {
    if let Some(rest) = message.strip_prefix("Invalid region in ARN: ") {
        let label = rest.split('`').nth(1).unwrap_or(message);
        return Error::new(format!(
            "Invalid host label to be bound to the hostname of the endpoint: \"{label}\"."
        ));
    }
    if message == "S3 Object Lambda does not support S3 Accelerate"
        || message == "Accelerate cannot be used with FIPS"
    {
        return Error::new(format!(
            "Unsupported configuration when using S3: {message}"
        ));
    }
    if [
        "S3 Outposts does not support",
        "S3 MRAP does not support",
        "S3 Object Lambda does not support",
        "Access Points do not support",
        "Invalid configuration:",
        "Client was configured for partition",
    ]
    .iter()
    .any(|prefix| message.starts_with(prefix))
    {
        return Error::new(format!(
            "Unsupported configuration when using S3 access-points: {message}"
        ));
    }
    if message.to_lowercase().starts_with("invalid arn:") {
        return Error::param_validation(format!("Parameter validation failed:\n{message}"));
    }
    Error::new(message)
}

/// Returns whether the connection is closed before the response.
fn is_closed(err: &(dyn std::error::Error + 'static)) -> bool {
    find_source::<hyper::Error>(err).is_some_and(hyper::Error::is_incomplete_message)
}

/// Returns whether the error of the request to the URL through a proxy is
/// the failure of the connection to the proxy, including the TLS handshake
/// with the proxy, but not with the server through the tunnel, nor the failure
/// of reading the response.
fn is_proxy_failure(err: &(dyn std::error::Error + 'static), url: &str, tls: bool) -> bool {
    if tls {
        // The TLS handshake of the request of HTTP is only with the proxy, and
        // the tunnel reports the failures of the connections to the proxy as
        // `TunnelError::ConnectFailed`, whose type is not exported.
        return url.starts_with("http://")
            || sources(err).any(|err| {
                err.to_string() == "tunnel error: failed to create underlying connection"
            });
    }
    find_source::<hyper_util::client::legacy::Error>(err).is_some_and(|err| err.is_connect())
}

/// Returns the error of the type in the sources of the error, including the
/// errors wrapped by the I/O errors whose sources skip them.
fn find_source<'a, T: std::error::Error + 'static>(
    err: &'a (dyn std::error::Error + 'static),
) -> Option<&'a T> {
    sources(err).find_map(|err| err.downcast_ref::<T>())
}

/// Returns the error and its sources, including the errors wrapped by the I/O
/// errors whose sources skip them.
pub fn sources<'a>(
    err: &'a (dyn std::error::Error + 'static),
) -> impl Iterator<Item = &'a (dyn std::error::Error + 'static)> {
    std::iter::successors(Some(err), |err| {
        match err
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
        {
            Some(inner) => Some(inner),
            None => err.source(),
        }
    })
}

fn root_cause<'a>(
    err: &'a (dyn std::error::Error + 'static),
) -> &'a (dyn std::error::Error + 'static) {
    let mut err = err;
    while let Some(source) = err.source() {
        err = source;
    }
    err
}

/// Displays an error with its sources, since SDK errors are terse at the top level.
struct Chain<'a>(&'a (dyn std::error::Error + 'static));

impl fmt::Display for Chain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)?;
        let mut source = self.0.source();
        while let Some(err) = source {
            write!(f, ": {err}")?;
            source = err.source();
        }
        Ok(())
    }
}

/// Formats the error in JSON, in the same way as `json.dump` with the indent
/// of four spaces.
fn format_json(code: &str, message: Option<&str>) -> String {
    format!("{}\n", error_value(code, message).to_json_pretty())
}

/// Formats the error in the text format, where the values are separated by
/// tabs in the order of the keys.
fn format_text(code: &str, message: Option<&str>) -> String {
    match message {
        Some(message) => format!("{code}\t{message}\n"),
        None => format!("{code}\n"),
    }
}

/// Formats the error in YAML, in the same way as the emitter of libyaml used
/// by the AWS CLI.
fn format_yaml(code: &str, message: Option<&str>) -> String {
    yaml::dump(&error_value(code, message))
}

/// Formats the error in the table format, in the same way as `MultiTable` of
/// the AWS CLI, which is converted to the vertical table if it is wider than
/// the terminal. The values are colored if `colored` is true.
fn format_table(code: &str, message: Option<&str>, terminal_width: usize, colored: bool) -> String {
    match table::build("error", &error_value(code, message)) {
        Ok(Some(table)) => table.render(terminal_width, colored, false),
        _ => String::new(),
    }
}

/// Returns the error with the code and the message, which is absent if the
/// error response has no message like botocore.
fn error_value(code: &str, message: Option<&str>) -> Value {
    let mut pairs = vec![("Code".to_owned(), Value::Str(code.to_owned()))];
    if let Some(message) = message {
        pairs.push(("Message".to_owned(), Value::Str(message.to_owned())));
    }
    Value::Map(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        // The expected outputs are of the formatters of the AWS CLI.
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/error_formats.json")).unwrap();
        for case in cases.as_array().unwrap() {
            let code = case["code"].as_str().unwrap();
            let message = case["message"].as_str();
            assert_eq!(
                format_json(code, message),
                case["json"].as_str().unwrap(),
                "{message:?}"
            );
            assert_eq!(
                format_text(code, message),
                case["text"].as_str().unwrap(),
                "{message:?}"
            );
            assert_eq!(
                format_yaml(code, message),
                case["yaml"].as_str().unwrap(),
                "{message:?}"
            );
            assert_eq!(
                format_table(code, message, 80, false),
                case["table"].as_str().unwrap(),
                "{message:?}"
            );
        }
    }
}
