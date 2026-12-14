// The paths in the outputs assume Unix.
#![cfg(unix)]

mod common;

use common::{ACCESS_KEY, Env, SECRET_KEY};

#[test]
fn invalid_arguments() {
    let env = Env::new();
    let result = env.run(&["unknown"]);
    assert_eq!(result.code, 252);
    let result = env.run(&["ls", "--unknown"]);
    assert_eq!(result.code, 252);
    let result = env.run(&["cp", "a", "s3://bucket/", "--acl", "invalid"]);
    assert_eq!(result.code, 252);
    let result = env.run(&["--version"]).success();
    assert!(
        result
            .stdout
            .starts_with(concat!("aws3 ", env!("CARGO_PKG_VERSION"), " ("))
    );
    let result = env.run(&["api", "list-buckets", "--version"]).success();
    assert!(result.stdout.starts_with("aws3 "));
    let result = env.run(&["ls", "--help"]).success();
    assert!(result.stdout.contains("--recursive"));
}

#[test]
fn completion() {
    let env = Env::new();
    for shell in ["bash", "zsh", "fish", "elvish", "powershell"] {
        let result = env.run(&["completion", shell]).success();
        assert!(result.stdout.contains("recursive"), "{shell}");
        // The completion subcommand is hidden from the completions.
        assert!(
            !result.stdout.contains("Generate the completion script"),
            "{shell}"
        );
    }
    let result = env.run(&["--help"]).success();
    assert!(!result.stdout.contains("completion"));
    let result = env
        .run_with_closed_stdout(&["completion", "bash"])
        .success();
    assert_eq!(result.stderr, "");
    let result = env.run(&["completion", "tcsh"]);
    assert_eq!(result.code, 252);
}

#[test]
fn connection_refused() {
    let env = Env::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let result = env.run_with_env(
        &["ls", "--endpoint-url", &endpoint],
        &[("AWS_MAX_ATTEMPTS", "1")],
    );
    assert_eq!(result.code, 255);
    assert!(
        result.stderr.contains(&format!(
            "Could not connect to the endpoint URL: \"{endpoint}/\""
        )),
        "{}",
        result.stderr
    );
}

#[test]
fn read_timeout() {
    let env = Env::new();
    // The listener accepts the connections in the backlog but never responds.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    for args in [
        &["ls", "s3://bucket/"][..],
        &["ls", "s3://bucket/", "--no-verify-ssl"],
    ] {
        let args = [
            args,
            &["--endpoint-url", &endpoint, "--cli-read-timeout", "1"],
        ]
        .concat();
        let result = env.run_with_env(&args, &[("AWS_MAX_ATTEMPTS", "1")]);
        assert_eq!(result.code, 255, "{}", result.stderr);
        assert!(
            result.stderr.contains(&format!(
                "Read timeout on endpoint URL: \"{endpoint}/bucket?"
            )),
            "{}",
            result.stderr
        );
    }
    drop(listener);
}

#[test]
fn closed_connection() {
    let env = Env::new();
    // The server reads the requests but closes the connections without the
    // responses.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::spawn({
        let count = count.clone();
        move || {
            use std::io::Read;
            for mut stream in listener.incoming().flatten() {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = stream.read(&mut [0; 4096]);
            }
        }
    });
    for option in [None, Some("--no-verify-ssl")] {
        let args = [
            &["ls", "s3://bucket/", "--endpoint-url", &endpoint][..],
            option.as_slice(),
        ]
        .concat();
        // The closed connections are retried.
        count.store(0, std::sync::atomic::Ordering::SeqCst);
        let result = env.run_with_env(&args, &[("AWS_MAX_ATTEMPTS", "2")]);
        assert_eq!(result.code, 255, "{}", result.stderr);
        assert!(
            result.stderr.contains(&format!(
                "Connection was closed before we received a valid response from \
                 endpoint URL: \"{endpoint}/bucket?"
            )),
            "{}",
            result.stderr
        );
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 2);

        // The proxies closing the connections of the forwarded requests are
        // reported as the failures of the proxies.
        let args = [&["ls", "s3://bucket/"][..], option.as_slice()].concat();
        let envs = [("HTTP_PROXY", endpoint.as_str()), ("AWS_MAX_ATTEMPTS", "1")];
        let result = env.run_with_env(&args, &envs);
        assert_eq!(result.code, 255, "{}", result.stderr);
        assert!(
            result
                .stderr
                .contains(&format!("Failed to connect to proxy URL: \"{endpoint}\"")),
            "{}",
            result.stderr
        );
    }
}

#[test]
fn reset_connection() {
    let env = Env::new();
    // The server reads the requests but resets the connections.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::spawn({
        let count = count.clone();
        move || {
            use tokio::io::AsyncReadExt;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                while let Ok((mut stream, _)) = listener.accept().await {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let _ = stream.read(&mut [0; 4096]).await;
                    let _ = stream.set_zero_linger();
                }
            });
        }
    });
    // The reset connections are retried by both of the clients.
    for option in [None, Some("--no-verify-ssl")] {
        let args = [
            &["ls", "s3://bucket/", "--endpoint-url", &endpoint][..],
            option.as_slice(),
        ]
        .concat();
        count.store(0, std::sync::atomic::Ordering::SeqCst);
        let result = env.run_with_env(&args, &[("AWS_MAX_ATTEMPTS", "2")]);
        assert_eq!(result.code, 255, "{}", result.stderr);
        assert_eq!(
            count.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "{option:?}: {}",
            result.stderr
        );
    }
}

/// Starts the server responding to every request with the status and the body,
/// and returns the endpoint and the counter of the requests.
fn serve(
    status: &'static str,
    body: &'static str,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let _ = write!(
                &stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (endpoint, count)
}

#[test]
fn retried_errors() {
    let env = Env::new();
    // The errors of the responses with the 200 status code are retried as 500
    // errors, and reported with the retries and the reason phrase.
    for (status, body, attempts, expected, requests) in [
        (
            "200 OK",
            "not xml",
            "3",
            "An error occurred (500) when calling the ListObjectsV2 operation \
             (reached max retries: 2): Internal Server Error",
            3,
        ),
        // The empty bodies are not retried, which botocore parses as empty.
        (
            "200 OK",
            "",
            "3",
            "An error occurred (500) when calling the ListObjectsV2 operation: \
             Internal Server Error",
            1,
        ),
        (
            "503 Service Unavailable",
            "<Error><Code>SlowDown</Code><Message>Please reduce your request rate.</Message></Error>",
            "2",
            "An error occurred (SlowDown) when calling the ListObjectsV2 operation \
             (reached max retries: 1): Please reduce your request rate.",
            2,
        ),
        (
            "404 Not Found",
            "nope",
            "3",
            "An error occurred (404) when calling the ListObjectsV2 operation: Not Found",
            1,
        ),
    ] {
        let (endpoint, count) = serve(status, body);
        let result = env.run_with_env(
            &["ls", "s3://bucket/", "--endpoint-url", &endpoint],
            &[("AWS_MAX_ATTEMPTS", attempts)],
        );
        assert_eq!(result.code, 254, "{status}");
        assert!(result.stderr.contains(expected), "{}", result.stderr);
        assert_eq!(
            count.load(std::sync::atomic::Ordering::SeqCst),
            requests,
            "{status}"
        );
    }
}

#[test]
fn retried_upload_parts() {
    let env = Env::new();
    env.bucket("bucket");
    let data = common::content(12 * 1024 * 1024 + 1);
    env.write("big.bin", &data);
    let config = env.config(
        r"[default]
s3 =
  multipart_threshold = 5MB
  multipart_chunksize = 5MB
  max_bandwidth = 200MB/s
",
    );
    let envs = [("AWS_CONFIG_FILE", config.to_str().unwrap())];
    // The first attempt of every part fails, and the retries are signed again
    // with the bodies read again, whose signatures the server verifies.
    let attempted = std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    env.intercept(move |request| {
        let query = request.uri.query()?;
        (request.method == http::Method::PUT
            && request.has_query("uploadId")
            && attempted.lock().unwrap().insert(query.to_owned()))
        .then(|| {
            common::xml_response(
                503,
                "<Error><Code>SlowDown</Code><Message>Please reduce your request rate.</Message></Error>",
            )
        })
    });
    let parts = |start: usize| {
        env.requests()[start..]
            .iter()
            .filter(|request| request.method == http::Method::PUT && request.has_query("uploadId"))
            .count()
    };
    let start = env.requests().len();
    let args = ["cp", "big.bin", "s3://bucket/file.bin", "--no-progress"];
    env.run_with_env(&args, &envs).success();
    assert_eq!(parts(start), 6);
    assert_eq!(env.object_content("bucket", "file.bin").unwrap(), data);

    let start = env.requests().len();
    let mut command = env.command(&["cp", "-", "s3://bucket/stdin.bin"]);
    command.envs(envs).stdin(std::process::Stdio::piped());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), &data).unwrap();
    common::Result::new(child.wait_with_output().unwrap()).success();
    assert_eq!(parts(start), 6);
    assert_eq!(env.object_content("bucket", "stdin.bin").unwrap(), data);
}

#[test]
fn region_redirect() {
    let env = Env::new();
    env.bucket("far");
    env.bucket_region("far", "ap-northeast-1");
    env.object("far", "src.txt", "source");
    env.write("dir/a.txt", "a");
    env.write("dir/b.txt", "b");
    let config = env.multipart_config();
    let envs = [(config[0].0, config[0].1.as_str())];
    env.write("big.bin", common::content(6 * 1024 * 1024));
    // Returns the number of the redirected requests of the run.
    let redirects = |args: &[&str]| {
        let start = env.requests().len();
        env.run_with_env(args, &envs).success();
        env.requests()[start..]
            .iter()
            .filter(|request| request.signed_region() != "ap-northeast-1")
            .count()
    };
    // The requests after the first redirect are sent to the region of the
    // bucket, but the concurrent requests before it are redirected as well.
    assert_eq!(redirects(&["ls", "s3://far"]), 1);
    assert!(redirects(&["cp", "dir", "s3://far/dir", "--recursive"]) <= 2);
    assert_eq!(redirects(&["cp", "big.bin", "s3://far/big.bin"]), 1);
    assert_eq!(redirects(&["cp", "s3://far/src.txt", "out.txt"]), 1);
    assert_eq!(
        redirects(&["cp", "s3://far/src.txt", "s3://far/copy.txt"]),
        1
    );
    assert_eq!(redirects(&["sync", "s3://far/dir", "synced"]), 1);
    assert_eq!(redirects(&["rm", "s3://far/dir", "--recursive"]), 1);
    assert_eq!(env.read("out.txt"), b"source");
    assert_eq!(env.read("synced/a.txt"), b"a");
    assert_eq!(env.object_content("far", "copy.txt").unwrap(), b"source");
    assert_eq!(env.object_content("far", "dir/a.txt"), None);
    assert_eq!(
        env.object_content("far", "big.bin").unwrap().len(),
        6 * 1024 * 1024
    );
}

#[test]
fn region_redirect_without_header() {
    let env = Env::new();
    for bucket in ["malformed", "moved"] {
        env.bucket(bucket);
        env.object(bucket, "a.txt", "a");
    }
    // The region of the bucket is found in the error body, or by HeadBucket
    // when the redirect does not tell it.
    env.intercept(|request| {
        let bucket = request.bucket();
        if !matches!(bucket, "malformed" | "moved") || request.signed_region() == "ap-northeast-1" {
            return None;
        }
        if bucket == "malformed" {
            return Some(common::xml_response(
                400,
                "<Error><Code>AuthorizationHeaderMalformed</Code><Message>The authorization \
                 header is malformed; the region 'us-east-1' is wrong; expecting \
                 'ap-northeast-1'</Message><Region>ap-northeast-1</Region></Error>",
            ));
        }
        if request.method == http::Method::HEAD {
            return Some(
                http::Response::builder()
                    .status(301)
                    .header("x-amz-bucket-region", "ap-northeast-1")
                    .body(s3s::Body::empty())
                    .unwrap(),
            );
        }
        Some(common::xml_response(
            301,
            "<Error><Code>PermanentRedirect</Code><Message>The bucket you are attempting to \
             access must be addressed using the specified endpoint.</Message></Error>",
        ))
    });
    for (bucket, redirected) in [("malformed", 1), ("moved", 2)] {
        let start = env.requests().len();
        let result = env.run(&["ls", &format!("s3://{bucket}/")]).success();
        assert!(result.stdout.ends_with(" a.txt\n"), "{}", result.stdout);
        let requests = &env.requests()[start..];
        let methods: Vec<_> = requests
            .iter()
            .map(|request| (request.method.as_str(), request.signed_region()))
            .collect();
        assert_eq!(
            requests
                .iter()
                .filter(|request| request.signed_region() != "ap-northeast-1")
                .count(),
            redirected,
            "{methods:?}"
        );
        assert_eq!(
            methods.last(),
            Some(&("GET", "ap-northeast-1")),
            "{methods:?}"
        );
    }
}

#[test]
fn no_credentials() {
    let env = Env::new();
    let mut command = env.command(&["ls"]);
    command
        .env_remove("AWS_ACCESS_KEY_ID")
        .env_remove("AWS_SECRET_ACCESS_KEY");
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(253));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Unable to locate credentials"), "{stderr}");

    // Anonymous requests do not need credentials.
    let mut command = env.command(&["ls", "--no-sign-request"]);
    command
        .env_remove("AWS_ACCESS_KEY_ID")
        .env_remove("AWS_SECRET_ACCESS_KEY");
    let output = command.output().unwrap();
    assert_ne!(output.status.code(), Some(253));
}

#[test]
fn login_session() {
    let env = Env::new();
    env.write("a.txt", "a");
    let config = env.config(
        r"[default]
login_session = arn:aws:iam::123456789012:user/Admin
",
    );
    let cache = env.path("login-cache");
    // The errors of the credentials of `aws login` are reported before any
    // requests, even on the dry runs.
    for args in [
        &["ls"][..],
        &["cp", "a.txt", "s3://bucket/a.txt", "--dryrun"],
    ] {
        let mut command = env.command(args);
        command
            .env_remove("AWS_ACCESS_KEY_ID")
            .env_remove("AWS_SECRET_ACCESS_KEY")
            .env("AWS_CONFIG_FILE", &config)
            .env("AWS_LOGIN_CACHE_DIRECTORY", &cache);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(255));
        assert_eq!(String::from_utf8_lossy(&output.stdout), "");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            "\naws3: [ERROR]: Error loading login session token: Unable to load a existing \
             login session for session arn:aws:iam::123456789012:user/Admin, Please \
             reauthenticate with 'aws login'.\n"
        );
    }

    // The token cache, named by the SHA-256 of the session, missing the
    // fields or not in JSON is reported like the AWS CLI.
    let hash = "10cabd19777b6651ac57333b55c7c10a1242b1c2337f40e674926d7324698347";
    for (content, message) in [
        (
            "{}",
            "Error loading login session token: Failed to load access token from token cache, \
             missing one or more required fields.",
        ),
        ("not json", &format!("'{hash}'")[..]),
    ] {
        env.write(&format!("login-cache/{hash}.json"), content);
        let mut command = env.command(&["ls"]);
        command
            .env_remove("AWS_ACCESS_KEY_ID")
            .env_remove("AWS_SECRET_ACCESS_KEY")
            .env("AWS_CONFIG_FILE", &config)
            .env("AWS_LOGIN_CACHE_DIRECTORY", &cache);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(255));
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            format!("\naws3: [ERROR]: {message}\n")
        );
    }
}

#[test]
fn endpoint_rule_errors() {
    let env = Env::new();
    let config = env.config("[default]\ns3 =\n  use_accelerate_endpoint = true\n");
    // The errors of the endpoint rules are reported before any requests, in
    // the same messages as the AWS CLI.
    for (args, envs, message) in [
        (
            &[
                "ls",
                "s3://arn:aws:s3:-us-east-1:123456789012:accesspoint/my-ap/",
            ][..],
            &[][..],
            "Invalid host label to be bound to the hostname of the endpoint: \"-us-east-1\".",
        ),
        (
            &["ls", "s3://bucket/"],
            &[
                ("AWS_CONFIG_FILE", config.to_str().unwrap()),
                ("AWS_USE_FIPS_ENDPOINT", "true"),
            ],
            "Unsupported configuration when using S3: Accelerate cannot be used with FIPS",
        ),
    ] {
        let mut command = env.command(args);
        command
            .env_remove("AWS_ENDPOINT_URL")
            .envs(envs.iter().copied());
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(255), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            format!("\naws3: [ERROR]: {message}\n")
        );
        assert!(env.requests().is_empty());
    }
}

#[test]
fn cli_error_format() {
    let env = Env::new();
    let run = |format: &[&str], envs: &[(&str, &str)]| {
        let mut args = vec!["presign", "s3://bucket"];
        args.extend(format);
        let result = env.run_with_env(&args, envs);
        assert_eq!(result.code, 252);
        result.stderr
    };
    let message = "Parameter validation failed:\nInvalid length for parameter Key, value: 0, \
                   valid min length: 1";
    assert_eq!(
        run(&[], &[]),
        format!("\naws3: [ERROR]: An error occurred (ParamValidation): {message}\n")
    );
    assert_eq!(
        run(&["--cli-error-format", "legacy"], &[]),
        format!("\naws3: [ERROR]: {message}\n")
    );
    let json = format!(
        r#"{{
    "Code": "ParamValidation",
    "Message": {}
}}
"#,
        serde_json::to_string(message).unwrap()
    );
    assert_eq!(run(&["--cli-error-format", "json"], &[]), json);
    assert_eq!(run(&[], &[("AWS_CLI_ERROR_FORMAT", "JSON")]), json);
    assert_eq!(
        run(&["--cli-error-format", "text"], &[]),
        format!("ParamValidation\t{message}\n")
    );
    let config = env.config("[default]\ncli_error_format = yaml\n");
    assert_eq!(
        run(&[], &[("AWS_CONFIG_FILE", config.to_str().unwrap())]),
        "Code: ParamValidation\nMessage: 'Parameter validation failed:\n\n  \
         Invalid length for parameter Key, value: 0, valid min length: 1'\n"
    );
    // The invalid formats of the environment variable are ignored.
    assert_eq!(
        run(&[], &[("AWS_CLI_ERROR_FORMAT", "bogus")]),
        run(&[], &[])
    );
}

#[test]
fn directory_buckets() {
    let env = Env::new();
    env.write("dir/a.txt", "a");
    let bucket = "s3://bucket--use1-az4--x-s3";
    let cases: [(&[&str], &str); 4] = [
        (
            &["mb", bucket],
            "Cannot use mb command with a directory bucket.",
        ),
        (
            &["sync", "dir", &format!("{bucket}/dir/")],
            "Cannot use sync command with a directory bucket.",
        ),
        (
            &["sync", &format!("{bucket}/dir/"), "dir", "--dryrun"],
            "Cannot use sync command with a directory bucket.",
        ),
        (
            &[
                "cp",
                &format!("{bucket}/dir/"),
                "out",
                "--recursive",
                "--case-conflict",
                "skip",
            ],
            "`skip` is not a valid value for `--case-conflict` when operating on S3 Express \
             directory buckets. Valid values: `warn`, `ignore`.",
        ),
    ];
    for (args, message) in cases {
        let result = env.run(args);
        assert_eq!(result.code, 252, "{args:?}");
        assert_eq!(
            result.stderr,
            format!("\naws3: [ERROR]: An error occurred (ParamValidation): {message}\n"),
        );
    }
    // The case conflicts are warned about without the newline, before the
    // transfers fail on the fake server without S3 Express.
    let source = format!("{bucket}/dir/");
    let result = env.run(&[
        "cp",
        &source,
        "out",
        "--recursive",
        "--case-conflict",
        "warn",
    ]);
    assert!(
        result.stderr.starts_with(
            "warning: Recursive copies/moves from an S3 Express directory bucket to a \
             case-insensitive local filesystem"
        ),
        "{}",
        result.stderr
    );
    assert!(
        !result.stderr.contains("s3-case-insensitivity.html.\n"),
        "{}",
        result.stderr
    );
}

#[test]
fn ca_bundle() {
    let env = Env::new();
    env.bucket("bucket");
    let result = env.run(&["ls", "--ca-bundle", "missing.pem"]);
    assert_eq!(result.code, 255);
    assert!(
        result
            .stderr
            .contains("Unable to load CA bundle missing.pem"),
        "{}",
        result.stderr
    );
    env.write("bad.pem", "garbage\n");
    let result = env.run_with_env(&["ls"], &[("AWS_CA_BUNDLE", "bad.pem")]);
    assert_eq!(result.code, 255);
    assert!(
        result.stderr.contains("no certificate found"),
        "{}",
        result.stderr
    );
    if let Ok(pem) = std::fs::read("/etc/ssl/cert.pem") {
        env.write("good.pem", pem);
        env.run(&["ls", "--ca-bundle", "good.pem"]).success();
    }
}

#[test]
fn timeouts_and_profile() {
    let env = Env::new();
    env.bucket("bucket");
    env.run(&[
        "ls",
        "--cli-connect-timeout",
        "0",
        "--cli-read-timeout",
        "0",
    ])
    .success();
    env.run(&[
        "ls",
        "--cli-connect-timeout",
        "5",
        "--cli-read-timeout",
        "5",
    ])
    .success();
    let path = env.config(&format!(
        "[profile other]\nregion = us-west-2\n\
         aws_access_key_id = {ACCESS_KEY}\naws_secret_access_key = {SECRET_KEY}\n"
    ));
    let path = path.to_string_lossy().into_owned();
    env.run_with_env(&["ls", "--profile", "other"], &[("AWS_CONFIG_FILE", &path)])
        .success();
}

#[test]
fn tls_verification() {
    let env = Env::new_tls();
    env.bucket("bucket");
    env.object("bucket", "a.txt", "hello");

    // The certificate signed by an unknown CA is rejected by the default.
    let result = env.run(&["ls", "s3://bucket/", "--cli-connect-timeout", "5"]);
    assert_eq!(result.code, 255);
    assert!(
        result.stderr.contains("SSL validation failed for https://"),
        "{}",
        result.stderr
    );

    // The CA bundle trusts the certificate.
    let result = env
        .run(&["ls", "s3://bucket/", "--ca-bundle", "ca.pem"])
        .success();
    assert!(result.stdout.ends_with(" a.txt\n"), "{}", result.stdout);

    // The CA bundle in the profile trusts the certificate, which is overridden
    // by the environment variable and the option.
    let config = env.config(&format!(
        "[default]\nca_bundle = {}\n",
        env.path("ca.pem").display()
    ));
    let config = config.to_string_lossy().into_owned();
    let envs = [("AWS_CONFIG_FILE", config.as_str())];
    env.run_with_env(&["ls", "s3://bucket/"], &envs).success();
    let envs = [
        ("AWS_CONFIG_FILE", config.as_str()),
        ("AWS_CA_BUNDLE", "missing.pem"),
    ];
    let result = env.run_with_env(&["ls", "s3://bucket/"], &envs);
    assert_eq!(result.code, 255);
    assert!(
        result
            .stderr
            .contains("Unable to load CA bundle missing.pem"),
        "{}",
        result.stderr
    );
    env.run_with_env(&["ls", "s3://bucket/", "--ca-bundle", "ca.pem"], &envs)
        .success();

    // The certificate is not verified with --no-verify-ssl.
    let result = env
        .run(&["ls", "s3://bucket/", "--no-verify-ssl"])
        .success();
    assert!(result.stdout.ends_with(" a.txt\n"), "{}", result.stdout);
    let result = env
        .run(&[
            "cp",
            "s3://bucket/a.txt",
            "out.txt",
            "--no-verify-ssl",
            "--no-progress",
        ])
        .success();
    assert_eq!(result.lines(), ["download: s3://bucket/a.txt to ./out.txt"]);
    assert_eq!(env.read("out.txt"), b"hello");
}

#[test]
fn proxy() {
    let env = Env::new();
    env.bucket("bucket");
    env.object("bucket", "a.txt", "hello");
    let proxy = env.proxy();
    let url = proxy.url(Some("user:pass"));

    // The requests to the HTTP endpoint are forwarded by HTTP_PROXY, with the
    // credentials of the proxy.
    let result = env
        .run_with_env(&["ls", "s3://bucket/"], &[("HTTP_PROXY", &url)])
        .success();
    assert!(result.stdout.ends_with(" a.txt\n"), "{}", result.stdout);
    let requests = proxy.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    let prefix = format!("GET {}/bucket", env.endpoint());
    assert!(requests[0].line.starts_with(&prefix), "{requests:?}");
    assert_eq!(requests[0].auth.as_deref(), Some("Basic dXNlcjpwYXNz"));

    // The lowercase name is also read.
    env.run_with_env(&["ls", "s3://bucket/"], &[("http_proxy", &url)])
        .success();
    assert_eq!(proxy.requests().len(), 2);

    // HTTPS_PROXY is not used for the HTTP endpoint, and NO_PROXY bypasses the
    // proxy.
    env.run_with_env(&["ls", "s3://bucket/"], &[("HTTPS_PROXY", &url)])
        .success();
    let envs = [("HTTP_PROXY", url.as_str()), ("NO_PROXY", "127.0.0.1")];
    env.run_with_env(&["ls", "s3://bucket/"], &envs).success();
    assert_eq!(proxy.requests().len(), 2);

    // The client of --no-verify-ssl also forwards the requests.
    env.run_with_env(
        &["ls", "s3://bucket/", "--no-verify-ssl"],
        &[("HTTP_PROXY", &url)],
    )
    .success();
    let requests = proxy.requests();
    assert!(requests[2].line.starts_with(&prefix), "{requests:?}");
    assert_eq!(requests[2].auth.as_deref(), Some("Basic dXNlcjpwYXNz"));

    // The responses of the proxies are the responses of the requests, e.g.
    // when the proxy fails to connect to the server.
    let (proxy_url, _) = serve("503 Service Unavailable", "");
    for args in [
        &["ls", "s3://bucket/"][..],
        &["ls", "s3://bucket/", "--no-verify-ssl"],
    ] {
        let envs = [
            ("HTTP_PROXY", proxy_url.as_str()),
            ("AWS_MAX_ATTEMPTS", "1"),
        ];
        let result = env.run_with_env(args, &envs);
        assert_eq!(result.code, 254, "{}", result.stderr);
        assert!(
            result
                .stderr
                .contains("(503) when calling the ListObjectsV2 operation"),
            "{}",
            result.stderr
        );
    }

    // The failures of the connections to the proxy are reported with the URL
    // of the proxy, whose credentials are masked like the AWS CLI.
    for args in [
        &["ls", "s3://bucket/"][..],
        &["ls", "s3://bucket/", "--no-verify-ssl"],
    ] {
        let result = env.run_with_env(args, &[("HTTP_PROXY", "http://user:pass@127.0.0.1:9")]);
        assert_eq!(result.code, 255, "{}", result.stderr);
        assert_eq!(
            result.stderr,
            "\naws3: [ERROR]: Failed to connect to proxy URL: \"http://***:***@127.0.0.1:9\"\n"
        );
    }

    // The timeouts of reading the responses through the proxy are not the
    // failures of the connections to the proxy.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let envs = [
        ("AWS_ENDPOINT_URL", endpoint.as_str()),
        ("HTTP_PROXY", &url),
    ];
    let args = ["ls", "s3://bucket/", "--cli-read-timeout", "1"];
    let result = env.run_with_env(&args, &envs);
    assert_eq!(result.code, 255, "{}", result.stderr);
    assert!(
        result.stderr.contains("Read timeout on endpoint URL"),
        "{}",
        result.stderr
    );
    drop(listener);
}

#[test]
fn proxy_tls() {
    let env = Env::new_tls();
    env.bucket("bucket");
    env.object("bucket", "a.txt", "hello");
    let proxy = env.proxy();
    let url = proxy.url(None);
    let host = env.endpoint().trim_start_matches("https://").to_owned();

    // The requests to the HTTPS endpoint are tunneled by HTTPS_PROXY, with or
    // without the verification of the certificate.
    let options: [&[&str]; 2] = [&["--ca-bundle", "ca.pem"], &["--no-verify-ssl"]];
    for (i, option) in options.iter().enumerate() {
        let args = [&["ls", "s3://bucket/"], *option].concat();
        let result = env.run_with_env(&args, &[("HTTPS_PROXY", &url)]).success();
        assert!(result.stdout.ends_with(" a.txt\n"), "{}", result.stdout);
        let requests = proxy.requests();
        assert_eq!(requests.len(), i + 1, "{requests:?}");
        assert_eq!(requests[i].line, format!("CONNECT {host} HTTP/1.1"));
        assert_eq!(requests[i].auth, None);
    }

    // HTTP_PROXY is not used for the HTTPS endpoint.
    env.run_with_env(
        &["ls", "s3://bucket/", "--no-verify-ssl"],
        &[("HTTP_PROXY", &url)],
    )
    .success();
    assert_eq!(proxy.requests().len(), 2);
}

#[test]
fn https_proxy() {
    let env = Env::new_tls();
    env.bucket("bucket");
    env.object("bucket", "a.txt", "hello");
    let proxy = env.tls_proxy();
    let url = proxy.url(None);
    let host = env.endpoint().trim_start_matches("https://").to_owned();
    let cas = [env.read("ca.pem"), env.read("proxy-ca.pem")].concat();
    env.write("cas.pem", cas);
    let envs = [("HTTPS_PROXY", url.as_str())];

    // The certificate of the proxy is verified with the CA bundle, or not
    // with --no-verify-ssl.
    let options: [&[&str]; 2] = [&["--ca-bundle", "cas.pem"], &["--no-verify-ssl"]];
    for (i, option) in options.iter().enumerate() {
        let args = [&["ls", "s3://bucket/"], *option].concat();
        let result = env.run_with_env(&args, &envs).success();
        assert!(result.stdout.ends_with(" a.txt\n"), "{}", result.stdout);
        let requests = proxy.requests();
        assert_eq!(requests.len(), i + 1, "{requests:?}");
        assert_eq!(requests[i].line, format!("CONNECT {host} HTTP/1.1"));
    }

    // The failures of verifying the certificate of the proxy are reported
    // with the URL of the proxy, and those of the server with the URL of the
    // request.
    let result = env.run_with_env(&["ls", "s3://bucket/", "--ca-bundle", "ca.pem"], &envs);
    assert_eq!(result.code, 255, "{}", result.stderr);
    assert_eq!(
        result.stderr,
        format!("\naws3: [ERROR]: Failed to connect to proxy URL: \"{url}\"\n")
    );
    let args = ["ls", "s3://bucket/", "--ca-bundle", "proxy-ca.pem"];
    let result = env.run_with_env(&args, &envs);
    assert_eq!(result.code, 255, "{}", result.stderr);
    assert!(
        result.stderr.contains(&format!(
            "SSL validation failed for {}/bucket",
            env.endpoint()
        )),
        "{}",
        result.stderr
    );

    // The requests to the HTTP endpoint are forwarded over the TLS connection
    // to the proxy, with or without the verification of the certificate.
    let env = Env::new();
    env.bucket("bucket");
    let proxy = env.tls_proxy();
    let url = proxy.url(None);
    let envs = [("HTTP_PROXY", url.as_str())];
    env.run_with_env(
        &["ls", "s3://bucket/", "--ca-bundle", "proxy-ca.pem"],
        &envs,
    )
    .success();
    env.run_with_env(&["ls", "s3://bucket/", "--no-verify-ssl"], &envs)
        .success();
    let requests = proxy.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    let prefix = format!("GET {}/bucket", env.endpoint());
    assert!(requests[0].line.starts_with(&prefix), "{requests:?}");
    assert!(requests[1].line.starts_with(&prefix), "{requests:?}");
    let result = env.run_with_env(&["ls", "s3://bucket/"], &envs);
    assert_eq!(
        result.stderr,
        format!("\naws3: [ERROR]: Failed to connect to proxy URL: \"{url}\"\n")
    );
}

#[test]
fn invalid_bucket_name() {
    let env = Env::new();
    env.write("a.txt", "a");
    let report = "Parameter validation failed:\nInvalid bucket name \"bad~name\": Bucket name must match the regex";

    // The requests are validated like the AWS CLI, so the errors are reported
    // in the same way as the errors of the requests.
    let result = env.run(&["ls", "s3://bad~name/"]);
    assert_eq!(result.code, 252);
    assert!(
        result.stderr.starts_with(&format!(
            "\naws3: [ERROR]: An error occurred (ParamValidation): {report}"
        )),
        "{}",
        result.stderr
    );
    let result = env.run(&["cp", "s3://bad~name/key", "out.txt"]);
    assert_eq!(result.code, 1);
    assert!(
        result.stderr.starts_with(&format!("fatal error: {report}")),
        "{}",
        result.stderr
    );
    let result = env.run(&["cp", "a.txt", "s3://bad~name/key", "--no-progress"]);
    assert_eq!(result.code, 1);
    assert!(
        result.stderr.starts_with(&format!(
            "upload failed: ./a.txt to s3://bad~name/key {report}"
        )),
        "{}",
        result.stderr
    );
    let result = env.run(&["rm", "s3://bad~name/key"]);
    assert_eq!(result.code, 1);
    assert!(
        result
            .stderr
            .starts_with(&format!("delete failed: s3://bad~name/key {report}"))
    );
    let result = env.run(&["mb", "s3://bad~name"]);
    assert_eq!(result.code, 1);
    assert!(
        result
            .stderr
            .starts_with(&format!("make_bucket failed: s3://bad~name {report}"))
    );

    // No requests are made on dry runs.
    let result = env
        .run(&["cp", "a.txt", "s3://bad~name/key", "--dryrun"])
        .success();
    assert_eq!(
        result.lines(),
        ["(dryrun) upload: ./a.txt to s3://bad~name/key"]
    );
}

#[test]
fn invalid_addressing_style() {
    let env = Env::new();
    env.bucket("bucket");
    env.write("a.txt", "a");
    let config = env.config(
        r"[default]
s3 =
  addressing_style = path-style
  max_concurrent_requests = 0
",
    );
    let envs = [("AWS_CONFIG_FILE", config.to_str().unwrap())];
    // The invalid addressing style is reported by all the commands before any
    // requests, and before the invalid transfer settings.
    for args in [
        &["ls", "s3://bucket/"][..],
        &["cp", "a.txt", "s3://bucket/a.txt", "--dryrun"],
        &["presign", "s3://bucket/a.txt"],
        &["mb", "s3://new-bucket"],
        &["api", "head-object", "--bucket", "bucket", "--key", "a.txt"],
    ] {
        let result = env.run_with_env(args, &envs);
        assert_eq!(result.code, 255, "{args:?}");
        assert_eq!(
            result.stderr,
            "\naws3: [ERROR]: S3 addressing style path-style is invalid. \
             Valid options are: 'auto', 'virtual', and 'path'\n"
        );
    }
    assert!(env.requests().is_empty());
}
