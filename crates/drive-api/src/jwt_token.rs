use crate::app_error::{AppError, Result};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};

const SIX_HOURS_SECS: i64 = 6 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenStatus {
    Invalid,
    Expired,
    RefreshRequired,
    Valid,
}

#[derive(Debug, Clone, Deserialize)]
pub struct JwtClaims {
    pub exp: i64,
    pub iat: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct JwtHeader {
    alg: Option<String>,
}

pub fn decode_jwt_claims(token: &str) -> Result<JwtClaims> {
    let mut parts = token.split('.');
    let header_seg = parts
        .next()
        .ok_or_else(|| AppError::Auth("Invalid JWT format".into()))?;
    let payload_seg = parts
        .next()
        .ok_or_else(|| AppError::Auth("Invalid JWT format".into()))?;
    if parts.next().is_none() || parts.next().is_some() {
        return Err(AppError::Auth("JWT must have 3 segments".into()));
    }

    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_seg.trim_end_matches('='))
        .map_err(|e| AppError::Auth(format!("Invalid JWT header base64: {e}")))?;
    let header: JwtHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| AppError::Auth(format!("Invalid JWT header JSON: {e}")))?;
    if header.alg.is_none() {
        return Err(AppError::Auth("JWT header missing 'alg'".into()));
    }

    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_seg.trim_end_matches('='))
        .map_err(|e| AppError::Auth(format!("Invalid JWT payload base64: {e}")))?;
    let claims: JwtClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|e| AppError::Auth(format!("Invalid JWT payload JSON: {e}")))?;
    if claims.exp < 0 {
        return Err(AppError::Auth("JWT negative exp".into()));
    }
    Ok(claims)
}

fn refresh_threshold_secs(claims: &JwtClaims) -> i64 {
    match claims.iat {
        Some(iat) if claims.exp > iat => (claims.exp - iat) / 2,
        _ => SIX_HOURS_SECS,
    }
}

pub fn evaluate_token_status(token: &str, now_secs: i64) -> TokenStatus {
    let Ok(claims) = decode_jwt_claims(token) else {
        return TokenStatus::Invalid;
    };
    let remaining = claims.exp - now_secs;
    if remaining <= 0 {
        return TokenStatus::Expired;
    }
    let threshold = refresh_threshold_secs(&claims);
    if remaining <= threshold {
        return TokenStatus::RefreshRequired;
    }
    TokenStatus::Valid
}

pub fn seconds_until_refresh(claims: &JwtClaims, now_secs: i64) -> u64 {
    let threshold = refresh_threshold_secs(claims);
    let secs = (claims.exp - now_secs - threshold).max(0);
    secs as u64
}

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_jwt(exp: i64, iat: Option<i64>) -> String {
        let h = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let p = match iat {
            Some(i) => URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp},"iat":{i}}}"#)),
            None => URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp}}}"#)),
        };
        format!("{h}.{p}.sig")
    }

    #[test]
    fn evaluates_half_lifetime_refresh() {
        let tok = fake_jwt(2000, Some(1000));
        assert_eq!(evaluate_token_status(&tok, 1400), TokenStatus::Valid);
        assert_eq!(
            evaluate_token_status(&tok, 1500),
            TokenStatus::RefreshRequired
        );
        assert_eq!(evaluate_token_status(&tok, 2000), TokenStatus::Expired);

        let claims = decode_jwt_claims(&tok).unwrap();
        assert_eq!(seconds_until_refresh(&claims, 1400), 100);
        assert_eq!(seconds_until_refresh(&claims, 1600), 0);

        let no_iat = fake_jwt(30_000, None);
        assert_eq!(evaluate_token_status(&no_iat, 1000), TokenStatus::Valid);
        assert_eq!(
            evaluate_token_status(&no_iat, 30_000 - 3600),
            TokenStatus::RefreshRequired
        );

        assert_eq!(evaluate_token_status("not-a-jwt", 0), TokenStatus::Invalid);
        assert_eq!(evaluate_token_status("a.b.c.d", 0), TokenStatus::Invalid);
        let no_alg = format!(
            "{}.{}.sig",
            URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT"}"#),
            URL_SAFE_NO_PAD.encode(r#"{"exp":100}"#)
        );
        assert_eq!(evaluate_token_status(&no_alg, 0), TokenStatus::Invalid);
        let neg_exp = fake_jwt(-5, None);
        assert_eq!(evaluate_token_status(&neg_exp, 0), TokenStatus::Invalid);
        assert!(now_unix_secs() > 1_700_000_000);
    }
}
