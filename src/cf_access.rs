//! Canonical Cloudflare Access service-token header resolution shared across
//! remote HTTP clients and OTLP telemetry export.

use anyhow::bail;

/// Environment variable holding the Cloudflare Access service-token client ID.
pub const CF_ACCESS_CLIENT_ID_ENV: &str = "CF_ACCESS_CLIENT_ID";
/// Environment variable holding the Cloudflare Access service-token client secret.
pub const CF_ACCESS_CLIENT_SECRET_ENV: &str = "CF_ACCESS_CLIENT_SECRET";

/// HTTP header carrying the Cloudflare Access client ID.
pub const CF_ACCESS_CLIENT_ID_HEADER: &str = "CF-Access-Client-Id";
/// HTTP header carrying the Cloudflare Access client secret.
pub const CF_ACCESS_CLIENT_SECRET_HEADER: &str = "CF-Access-Client-Secret";

fn normalize_credential(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn validate_header_value(env_name: &str, value: &str) -> anyhow::Result<()> {
    if !value.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        bail!(
            "{env_name} contains invalid HTTP header characters (must be printable ASCII)"
        );
    }
    Ok(())
}

/// Return `true` when `url` parses with an `https` scheme (case-insensitive).
fn is_https_url(url: &str) -> bool {
    url::Url::parse(url.trim())
        .map(|parsed| parsed.scheme().eq_ignore_ascii_case("https"))
        .unwrap_or(false)
}

/// Resolve optional Cloudflare Access service-token headers from raw ID/secret values.
///
/// Trims both values and treats empty or whitespace-only strings as absent.
/// Returns `Ok(None)` when both credentials are absent (allowing unauthenticated
/// local/cluster HTTP servers), and errors if only one credential is provided
/// without leaking the provided credential value in the error message.
pub fn resolve_cf_access_headers(
    id: Option<&str>,
    secret: Option<&str>,
) -> anyhow::Result<Option<[(&'static str, String); 2]>> {
    match (normalize_credential(id), normalize_credential(secret)) {
        (Some(id), Some(secret)) => {
            validate_header_value(CF_ACCESS_CLIENT_ID_ENV, &id)?;
            validate_header_value(CF_ACCESS_CLIENT_SECRET_ENV, &secret)?;
            Ok(Some([
                (CF_ACCESS_CLIENT_ID_HEADER, id),
                (CF_ACCESS_CLIENT_SECRET_HEADER, secret),
            ]))
        }
        (None, None) => Ok(None),
        (None, Some(_)) => bail!(
            "{CF_ACCESS_CLIENT_SECRET_ENV} is set without {CF_ACCESS_CLIENT_ID_ENV}; both must be set together"
        ),
        (Some(_), None) => bail!(
            "{CF_ACCESS_CLIENT_ID_ENV} is set without {CF_ACCESS_CLIENT_SECRET_ENV}; both must be set together"
        ),
    }
}

/// Resolve Cloudflare Access service-token headers for `url`.
///
/// Returns `Ok(None)` immediately when `url` does not use the `https` scheme so
/// service-token credentials are never transmitted over plaintext HTTP (and local
/// `http://127.0.0.1` calls are unaffected even if only one variable is set).
/// For `https` URLs, delegates to [`resolve_cf_access_headers`].
pub fn resolve_cf_access_headers_for_url(
    url: &str,
    id: Option<&str>,
    secret: Option<&str>,
) -> anyhow::Result<Option<[(&'static str, String); 2]>> {
    if !is_https_url(url) {
        return Ok(None);
    }
    resolve_cf_access_headers(id, secret)
}

/// Read Cloudflare Access service-token headers from `CF_ACCESS_CLIENT_ID` and
/// `CF_ACCESS_CLIENT_SECRET` in the process environment.
pub fn cf_access_headers_from_env() -> anyhow::Result<Option<[(&'static str, String); 2]>> {
    let id = std::env::var(CF_ACCESS_CLIENT_ID_ENV).ok();
    let secret = std::env::var(CF_ACCESS_CLIENT_SECRET_ENV).ok();
    resolve_cf_access_headers(id.as_deref(), secret.as_deref())
}

/// Read Cloudflare Access service-token headers from the process environment,
/// scoped strictly to `https` URLs.
///
/// Returns `Ok(None)` without reading credentials when `url` is not `https`.
pub fn cf_access_headers_for_url(url: &str) -> anyhow::Result<Option<[(&'static str, String); 2]>> {
    if !is_https_url(url) {
        return Ok(None);
    }
    let id = std::env::var(CF_ACCESS_CLIENT_ID_ENV).ok();
    let secret = std::env::var(CF_ACCESS_CLIENT_SECRET_ENV).ok();
    resolve_cf_access_headers_for_url(url, id.as_deref(), secret.as_deref())
}

/// Shared mutex serializing unit tests that mutate process environment variables
/// (`CF_ACCESS_*`, `OTEL_*`, `PKB_MCP_*`, `TRACEPARENT`, etc.).
#[cfg(test)]
pub(crate) static ENV_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// RAII guard restoring captured environment variables on drop, even on panic.
#[cfg(test)]
pub(crate) struct EnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);

#[cfg(test)]
impl EnvGuard {
    pub(crate) fn capture(keys: &[&'static str]) -> Self {
        Self(keys.iter().map(|&k| (k, std::env::var_os(k))).collect())
    }
}

#[cfg(test)]
impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in self.0.drain(..).rev() {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_present_trims_whitespace() {
        let headers =
            resolve_cf_access_headers(Some("  client-id-123 \n"), Some("\t secret-xyz  "))
                .expect("both credentials should resolve")
                .expect("headers should be Some");
        assert_eq!(
            headers,
            [
                ("CF-Access-Client-Id", "client-id-123".to_string()),
                ("CF-Access-Client-Secret", "secret-xyz".to_string()),
            ]
        );
    }

    #[test]
    fn both_absent_returns_none() {
        assert_eq!(
            resolve_cf_access_headers(None, None).expect("both absent should be Ok"),
            None
        );
    }

    #[test]
    fn whitespace_only_both_absent_returns_none() {
        assert_eq!(
            resolve_cf_access_headers(Some("   \t"), Some("\n  "))
                .expect("whitespace-only credentials should be treated as absent"),
            None
        );
    }

    #[test]
    fn missing_id_errors_without_leaking_secret() {
        let secret = "super-sensitive-secret-value";
        let err = resolve_cf_access_headers(None, Some(secret))
            .expect_err("missing client ID should error");
        let msg = err.to_string();
        assert!(
            msg.contains(CF_ACCESS_CLIENT_ID_ENV),
            "error should name {CF_ACCESS_CLIENT_ID_ENV}, got: {msg}"
        );
        assert!(
            !msg.contains(secret),
            "error must not contain the secret value, got: {msg}"
        );
    }

    #[test]
    fn invalid_header_characters_error_without_leaking_value() {
        for bad in [
            "id-with\nnewline",
            "id-with\r\ncrlf",
            "id-with\0nul",
            "id-with\ttab",
            "id-with-é-nonascii",
        ] {
            let err = resolve_cf_access_headers(Some(bad), Some("valid-secret"))
                .expect_err("invalid client ID chars must error");
            let msg = err.to_string();
            assert!(
                msg.contains(CF_ACCESS_CLIENT_ID_ENV),
                "error should name {CF_ACCESS_CLIENT_ID_ENV}, got: {msg}"
            );
            assert!(
                !msg.contains(bad),
                "error must not contain client ID value, got: {msg}"
            );
            assert!(
                !msg.contains("valid-secret"),
                "error must not contain client secret value, got: {msg}"
            );
        }

        for bad in [
            "secret-with\nnewline",
            "secret-with\r\ncrlf",
            "secret-with\0nul",
            "secret-with\ttab",
            "secret-with-é-nonascii",
        ] {
            let err = resolve_cf_access_headers(Some("valid-id"), Some(bad))
                .expect_err("invalid client secret chars must error");
            let msg = err.to_string();
            assert!(
                msg.contains(CF_ACCESS_CLIENT_SECRET_ENV),
                "error should name {CF_ACCESS_CLIENT_SECRET_ENV}, got: {msg}"
            );
            assert!(
                !msg.contains(bad),
                "error must not contain client secret value, got: {msg}"
            );
            assert!(
                !msg.contains("valid-id"),
                "error must not contain client ID value, got: {msg}"
            );
        }
    }

    #[test]
    fn missing_secret_errors_without_leaking_id() {
        let id = "sensitive-client-id-value";
        let err = resolve_cf_access_headers(Some(id), Some("   "))
            .expect_err("missing client secret should error");
        let msg = err.to_string();
        assert!(
            msg.contains(CF_ACCESS_CLIENT_SECRET_ENV),
            "error should name {CF_ACCESS_CLIENT_SECRET_ENV}, got: {msg}"
        );
        assert!(
            !msg.contains(id),
            "error must not contain the client ID value, got: {msg}"
        );
    }

    #[test]
    fn resolve_for_url_scopes_headers_to_https_only() {
        for url in [
            "http://127.0.0.1:8026/mcp",
            "http://example.com/mcp",
            "ftp://example.com/resource",
            "not-a-valid-url",
        ] {
            assert_eq!(
                resolve_cf_access_headers_for_url(url, Some("id"), Some("secret"))
                    .expect("non-https URL must return Ok(None)"),
                None,
                "expected None for non-https URL {url}"
            );
            assert_eq!(
                resolve_cf_access_headers_for_url(url, None, Some("secret"))
                    .expect("non-https URL must not fail on partial credentials"),
                None,
                "expected None for non-https URL {url} with partial creds"
            );
        }

        for url in ["https://example.com/mcp", "HTTPS://example.com/mcp"] {
            let headers = resolve_cf_access_headers_for_url(url, Some("id"), Some("secret"))
                .expect("https URL should resolve")
                .expect("https URL should return Some");
            assert_eq!(headers[0], (CF_ACCESS_CLIENT_ID_HEADER, "id".to_string()));
            assert_eq!(
                headers[1],
                (CF_ACCESS_CLIENT_SECRET_HEADER, "secret".to_string())
            );
            assert_eq!(
                resolve_cf_access_headers_for_url(url, None, None).unwrap(),
                None
            );
            assert!(resolve_cf_access_headers_for_url(url, Some("id"), None).is_err());
        }
    }

    #[test]
    fn cf_access_headers_for_url_reads_env_only_for_https() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&[CF_ACCESS_CLIENT_ID_ENV, CF_ACCESS_CLIENT_SECRET_ENV]);

        std::env::set_var(CF_ACCESS_CLIENT_ID_ENV, "env-id");
        std::env::set_var(CF_ACCESS_CLIENT_SECRET_ENV, "env-secret");
        assert_eq!(
            cf_access_headers_for_url("http://127.0.0.1:8026/mcp").unwrap(),
            None
        );
        assert_eq!(
            cf_access_headers_for_url("https://example.com/mcp").unwrap(),
            Some([
                (CF_ACCESS_CLIENT_ID_HEADER, "env-id".to_string()),
                (CF_ACCESS_CLIENT_SECRET_HEADER, "env-secret".to_string()),
            ])
        );

        std::env::remove_var(CF_ACCESS_CLIENT_ID_ENV);
        assert_eq!(
            cf_access_headers_for_url("http://127.0.0.1:8026/mcp").unwrap(),
            None
        );
        assert!(cf_access_headers_for_url("https://example.com/mcp").is_err());

        std::env::remove_var(CF_ACCESS_CLIENT_SECRET_ENV);
        assert_eq!(
            cf_access_headers_for_url("https://example.com/mcp").unwrap(),
            None
        );
    }
}
