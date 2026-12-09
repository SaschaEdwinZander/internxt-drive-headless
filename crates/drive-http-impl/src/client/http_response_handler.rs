use drive_api::app_error::{AppError, Result};
use reqwest::{Method, Response};
use serde::de::DeserializeOwned;

pub(super) fn http_err(e: reqwest::Error) -> AppError {
    AppError::Http(e.to_string())
}

fn extract_cloudflare_ray_id(html: &str) -> Option<&str> {
    let marker = "Cloudflare Ray ID:";
    let idx = html.find(marker)?;
    let rest = &html[idx + marker.len()..];
    let strong_start = rest.find("<strong")?;
    let gt = rest[strong_start..].find('>')?;
    let val_start = strong_start + gt + 1;
    let val_end = rest[val_start..].find("</strong>")?;
    let ray = rest[val_start..val_start + val_end].trim();
    if ray.is_empty() { None } else { Some(ray) }
}

pub(super) fn format_api_error(method: &Method, path: &str, text: &str) -> String {
    if (text.contains("Attention Required! | Cloudflare") || text.contains("cf-error-details"))
        && text.contains("Cloudflare")
    {
        let ray = extract_cloudflare_ray_id(text)
            .map(|r| format!(" (Ray ID: {r})"))
            .unwrap_or_default();
        return format!(
            "{method} {path}: blocked by Cloudflare WAF{ray}. If password login stays blocked, sign in once via browser SSO: `internxt-drive-headless login --sso-url \"internxt://login-success?...\"`"
        );
    }
    format!("{method} {path}: {text}")
}

const MAX_ERROR_BODY_CHARS: usize = 400;

fn truncate_body_preview(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{preview}... (truncated, total {} bytes)", text.len())
    } else {
        preview
    }
}

pub(super) async fn parse_json_response<T: DeserializeOwned>(
    method: &Method,
    path: &str,
    resp: Response,
) -> Result<T> {
    let status = resp.status();
    let text = resp.text().await.map_err(http_err)?;
    if !status.is_success() {
        return Err(AppError::Api {
            status: status.as_u16(),
            message: format_api_error(method, path, &text),
        });
    }
    serde_json::from_str::<T>(&text).map_err(|e| AppError::Api {
        status: status.as_u16(),
        message: format!(
            "{method} {path}: Failed to parse JSON response: {e}; body={}",
            truncate_body_preview(&text, MAX_ERROR_BODY_CHARS)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_cloudflare_html_error_with_ray_id() {
        let html = r#"<!DOCTYPE html><html><head><title>Attention Required! | Cloudflare</title></head><body><p><span>Cloudflare Ray ID: <strong class="font-semibold">a5c188dbdcba78ab</strong></span></p></body></html>"#;
        let msg = format_api_error(&Method::POST, "/auth/login", html);
        assert!(msg.contains("POST /auth/login"));
        assert!(msg.contains("Ray ID: a5c188dbdcba78ab"));
        assert!(msg.contains("--sso-url"));
    }

    #[test]
    fn truncates_long_error_body_previews() {
        assert_eq!(truncate_body_preview("short", 10), "short");
        let long = "ä".repeat(500);
        let truncated = truncate_body_preview(&long, 50);
        assert!(truncated.contains("... (truncated, total 1000 bytes)"));
        assert_eq!(
            truncated.chars().take(50).collect::<String>(),
            "ä".repeat(50)
        );
    }

    #[tokio::test]
    async fn parses_retry_after_and_json_responses() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/ok"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({"n": 7})),
            )
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/bad-json"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_string("x".repeat(1000)))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/err"))
            .respond_with(
                wiremock::ResponseTemplate::new(429)
                    .insert_header("Retry-After", "2")
                    .set_body_string("slow down"),
            )
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let ok_resp = client
            .get(format!("{}/ok", server.uri()))
            .send()
            .await
            .unwrap();
        let v: serde_json::Value = parse_json_response(&Method::GET, "/ok", ok_resp)
            .await
            .unwrap();
        assert_eq!(v["n"], 7);

        let bad_resp = client
            .get(format!("{}/bad-json", server.uri()))
            .send()
            .await
            .unwrap();
        let err = parse_json_response::<serde_json::Value>(&Method::GET, "/bad-json", bad_resp)
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("truncated, total 1000 bytes"));
        assert!(msg.len() < 700);

        let err_resp = client
            .get(format!("{}/err", server.uri()))
            .send()
            .await
            .unwrap();
        assert!(
            parse_json_response::<serde_json::Value>(&Method::GET, "/err", err_resp)
                .await
                .is_err()
        );
        assert_eq!(
            format_api_error(&Method::GET, "/x", "plain error"),
            "GET /x: plain error"
        );
    }
}
