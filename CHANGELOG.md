# Changelog
## [v0.5.2](https://github.com/itchyny/aws3/compare/v0.5.1..v0.5.2) (2026-12-15)
* list the local files on `cp`, `mv`, and `sync` with one `stat` for each file, opening only
  the files whose permission bits do not allow everyone to read them, which makes the
  listings of many files faster
* skip the local files denied by the access control lists on the failures of the uploads
  with the same warning as the files not readable by the permission bits
* match the paths against the patterns of `--exclude` and `--include` options by the literal
  parts first, which makes the filters on many objects and files faster
* format the outputs of `api` as JSON, YAML, text, and table with fewer allocations, which
  makes the outputs of large responses faster
* look up the current directory once on `cp`, `mv`, and `sync` instead of for each file
  transferred, which makes the transfers of many files faster
* show the revision of the commit in the output of `--version` option of the binaries built
  from the git repository, including the binaries of the releases, and show the name as
  `aws3` in the output of the subcommands

## [v0.5.1](https://github.com/itchyny/aws3/compare/v0.5.0..v0.5.1) (2026-12-06)
* decode the keys listed on `ls`, `cp`, `mv`, `rm`, and `sync` only when the response is
  URL-encoded, so that the storages ignoring the encoding type do not get other objects
  transferred or deleted, e.g. `a b` for the listed key `a+b`
* escape `*`, `?`, and `[` of the source and the destination paths joined to the patterns of
  `--exclude` and `--include` options, so that the filters match the files under the
  directories like `[b]`, which were deleted or uploaded on `sync` despite the filters
* match the paths only against the patterns of `--exclude` and `--include` options joined to
  their own source or destination paths, so that the objects under the destination nested
  in the source are not filtered out by the patterns joined to the destination
* forward the requests of HTTP through the proxies with `--no-verify-ssl` option instead of
  tunneling them by `CONNECT`, which the proxies may allow only to the ports of HTTPS
* retry the connections reset or closed before the responses with `--no-verify-ssl` option,
  as without the option
* report the connect and the read timeouts as `Connect timeout on endpoint URL` and `Read
  timeout on endpoint URL` instead of the failures to connect
* report the connections closed before the responses as `Connection was closed before we
  received a valid response`, or as the failure to connect to the proxy for the requests
  of HTTP forwarded by it

## [v0.5.0](https://github.com/itchyny/aws3/compare/v0.4.0..v0.5.0) (2026-12-01)
* delete objects in batches of `DeleteObjects` on `rm` with `--recursive` option and `sync`
  with `--delete` option, up to four batches at once, which makes the deletions of many
  objects up to 10 times faster, falling back to deleting each object on the storages
  without support
* send the batches of `DeleteObjects` again with backoff on the throttling and the transient
  errors, halving the batches sent at once on the throttling, and the objects failed with
  the transient errors in the batches again in smaller batches
* list objects in parallel ranges on `cp` and `mv` with `--recursive` option, which makes
  the listings of many objects with filters faster
* ignore the credentials in the environment variables when the profile is specified by
  `--profile` option
* report the profile not found in the config files specified by `--profile` option or
  `AWS_PROFILE`, the source profile of the role not found, the access key in the
  environment variables without the secret key, and the invalid addressing style in the
  `s3` section, before any requests
* report the errors of STS and SSO on resolving the credentials, and of the sessions of
  directory buckets, with the error codes and the messages
* resolve the credentials of web identity without the region configured
* resolve `~` in the paths of `file://` and `fileb://` with `USERPROFILE` on Windows, and
  the config files with `HOMEDRIVE` and `HOMEPATH` when `HOME` and `USERPROFILE` are unset
* fail `mv` with `--recursive` option between the same prefix with and without the trailing
  slash, e.g. `mv s3://bucket/dir s3://bucket/dir/ --recursive`, before any requests instead
  of deleting the objects after copying them onto themselves
* keep the objects under the source on `sync` with `--delete` option between the nested
  prefixes in a bucket, which were deleted while being copied
* list the source entirely before the transfers on `cp`, `mv`, and `sync` when the
  destination is under the source in a bucket, so that the copies are not transferred again
* delete the source of `mv` only if it is the object transferred, so that the object written
  to the source during the move is kept
* keep the local file of `mv` modified during the upload instead of removing it
* keep the files created during the downloads with `--no-overwrite` option, e.g. of another
  key of the same path like `a//b` and `a/b`
* fail the downloads in ranges when the response body does not match the requested range,
  e.g. on the storages ignoring the ranges, instead of writing a broken file
* detect the case conflicts of the keys being downloaded with `--case-conflict` option, and
  delete the local files on `sync` with `--delete` option before comparing the next files,
  so that the downloads of the keys differing only by case are kept
* keep the local files differing only by case from the keys downloaded or skipped on `sync`
  with `--delete` option, which are the same files on case-insensitive file systems
* abort the multipart uploads cancelled by Ctrl-C while aborting them, and wait for the
  parts in progress before aborting the failed multipart uploads, so that no parts remain
* stop reading `AWS_DEFAULT_PROFILE` environment variable, which is no longer documented

## [v0.4.0](https://github.com/itchyny/aws3/compare/v0.3.0..v0.4.0) (2026-11-18)
* support `api` subcommand compatible with `aws s3api` for 45 commonly used operations of
  objects, listing, multipart uploads, buckets, configurations of versioning, public access
  blocks, policies, encryption, lifecycle, CORS, ACLs, notifications, logging, and tagging,
  with the same options, outputs, errors, and exit codes
* support `--query` option with JMESPath expressions, and `--output` option in `json`,
  `text`, `table`, `yaml`, `yaml-stream`, and `off` formats, from the environment variable
  and the profile in the same way as the AWS CLI
* paginate the list operations automatically with `--page-size`, `--max-items`,
  `--starting-token`, and `--no-paginate` options
* parse the structured arguments in the shorthand syntax and JSON, and validate them in the
  same way as the AWS CLI
* load the values of the arguments from the files of `file://` and `fileb://` in the same
  way as the AWS CLI
* merge the content encoding of `--content-encoding` option and `aws-chunked` into one
  header on uploads, in the same way as the AWS CLI
* omit the message in the structured formats of `--cli-error-format` when the error response
  has no message
* publish the Docker images for `linux/amd64` and `linux/arm64` based on `distroless/static`
  to GitHub Container Registry, with the attestations of the build provenance

## [v0.3.0](https://github.com/itchyny/aws3/compare/v0.2.0..v0.3.0) (2026-11-11)
* send the requests through the proxies of `HTTP_PROXY` and `HTTPS_PROXY` except for the
  hosts of `NO_PROXY`, including the proxies of HTTPS and with `--no-verify-ssl`, and report
  the failures of the connections to the proxies in the same way as the AWS CLI
* support `completion` subcommand to generate the shell completion scripts, and include the
  scripts for bash, zsh, fish, PowerShell, and elvish in the release archives
* release the statically linked binaries for Linux with musl
* attest the build provenance of the release archives, and include the attestation bundle
  in the releases
* stop `ls` and `presign` without errors when the reader of the output has gone away, e.g.
  on piping to `head`
* reduce CPU time and memory of the transfers of many small files

## [v0.2.0](https://github.com/itchyny/aws3/compare/v0.1.0..v0.2.0) (2026-11-07)
* support `--tags` option to set tags on the objects uploaded from local paths
* support `--debug` option to write the logs of the requests and the responses
* parse `--metadata` option in the shorthand syntax with lists, maps, quotes, and parameter
  files, and reject the values which are not strings and the metadata with non-ASCII
  characters
* copy annotations of the objects on multipart copies with `--copy-props all`
* presign URLs of Multi-Region Access Points with any expirations
* reject `mb`, `sync`, and case conflict detection on directory buckets
* retry the responses of errors with the 200 status code, and report the retries and the
  reason phrases of the status codes in the error messages
* report the URLs of the requests on connection and TLS errors
* report the progress of uploads and downloads more frequently

## [v0.1.0](https://github.com/itchyny/aws3/compare/b09d382..v0.1.0) (2026-11-04)
* initial implementation of the command compatible with `aws s3`
* implement all the subcommands of `aws s3`: `ls`, `cp`, `mv`, `rm`, `sync`, `mb`, `rb`,
  `presign`, and `website`, with the same options, outputs, and exit codes
* implement uploads, downloads, and copies with multipart transfers, streaming of the
  standard input and output, `--exclude` and `--include` filters, and dry runs
* implement `sync` with `--delete`, `--size-only`, `--exact-timestamps`, and
  `--case-conflict`
* support the properties of objects: metadata, content headers, storage classes, ACLs and
  grants, tags with `--copy-props`, and server-side encryption of SSE-S3, SSE-KMS, and SSE-C
* support checksums of CRC64NVME by default and `--checksum-algorithm`, with the validation
  of full object checksums on multipart downloads, `request_checksum_calculation`, and
  `response_checksum_validation`
* load the credentials, the region, and the settings in the same way as the AWS CLI, from
  the environment variables, profiles, SSO, credential process, and `aws login`
* support the settings of the `s3` section: `multipart_threshold`, `multipart_chunksize`,
  `max_concurrent_requests`, `max_queue_size`, `max_bandwidth`, `addressing_style`,
  `use_accelerate_endpoint`, `use_dualstack_endpoint`, `use_arn_region`,
  `s3_disable_multiregion_access_points`, and `payload_signing_enabled`
* support custom endpoints and S3-compatible storage, CA bundles, and `--no-verify-ssl`
* support access point ARNs, Multi-Region Access Points, and S3 on Outposts access points,
  with `--validate-same-s3-paths` to prevent moving objects onto themselves
* redirect the requests to the regions of the buckets
* pin the ETags of multipart downloads and copies to detect the objects modified during
  the transfers
* validate bucket names, paths, and transfer settings with the same errors as the AWS CLI
* support `--cli-error-format` with the `enhanced`, `legacy`, `json`, `yaml`, `text`, and
  `table` formats
* abort multipart uploads and remove temporary files on Ctrl-C
* transfer many small files faster with 64 concurrent requests by default, and large files
  with less CPU and memory by streaming the parts
