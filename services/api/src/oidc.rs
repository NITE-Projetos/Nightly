use anyhow::{Context, Result, anyhow};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use nightly_application::EntraOidcConfig;
use rand::RngCore;
use reqwest::Client;
use secrecy::ExposeSecret;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use url::Url;

pub struct PkceChallenge {
    pub verifier: String,
    pub challenge: String,
}

pub fn generate_pkce() -> PkceChallenge {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    PkceChallenge {
        verifier,
        challenge,
    }
}

pub fn build_authorize_url(
    cfg: &EntraOidcConfig,
    state: &str,
    nonce: &str,
    pkce_challenge: &str,
) -> Result<String> {
    let mut url = Url::parse(&format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/authorize",
        cfg.tenant_id
    ))
    .context("invalid Entra ID authorize URL")?;

    url.query_pairs_mut()
        .append_pair("client_id", &cfg.client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", &cfg.redirect_uri)
        .append_pair("response_mode", "query")
        .append_pair("scope", "openid profile email")
        .append_pair("state", state)
        .append_pair("nonce", nonce)
        .append_pair("code_challenge", pkce_challenge)
        .append_pair("code_challenge_method", "S256");

    Ok(url.to_string())
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    id_token: String,
}

#[derive(Debug, Deserialize)]
pub struct EntraIdTokenClaims {
    pub iss: String,
    pub aud: String,
    pub sub: String,
    pub nonce: Option<String>,
    pub preferred_username: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
}

pub async fn exchange_code_and_verify(
    cfg: &EntraOidcConfig,
    code: &str,
    pkce_verifier: &str,
    expected_nonce: &str,
) -> Result<EntraIdTokenClaims> {
    let http = Client::builder().build()?;

    let token_url = format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
        cfg.tenant_id
    );

    let mut form = vec![
        ("client_id", cfg.client_id.clone()),
        ("grant_type", "authorization_code".to_string()),
        ("code", code.to_string()),
        ("redirect_uri", cfg.redirect_uri.clone()),
        ("code_verifier", pkce_verifier.to_string()),
    ];
    if let Some(secret) = &cfg.client_secret {
        form.push(("client_secret", secret.expose_secret().to_string()));
    }

    let resp = http
        .post(&token_url)
        .form(&form)
        .send()
        .await
        .context("failed calling Entra ID token endpoint")?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let safe_body = nightly_observability::redact_secrets(&body);
        return Err(anyhow!(
            "Entra ID token exchange rejected (HTTP {status}): {safe_body}"
        ));
    }

    let token_resp = resp
        .json::<TokenEndpointResponse>()
        .await
        .context("invalid Entra ID token response")?;

    let header = decode_header(&token_resp.id_token).context("invalid ID token header")?;
    let kid = header
        .kid
        .ok_or_else(|| anyhow!("ID token missing kid header"))?;

    let jwks_url = format!(
        "https://login.microsoftonline.com/{}/discovery/v2.0/keys",
        cfg.tenant_id
    );
    let jwks = http
        .get(&jwks_url)
        .send()
        .await
        .context("failed fetching Entra ID JWKS")?
        .error_for_status()?
        .json::<JwkSet>()
        .await
        .context("invalid Entra ID JWKS payload")?;

    let jwk = jwks
        .find(&kid)
        .ok_or_else(|| anyhow!("matching JWK not found for kid '{kid}'"))?;
    let decoding_key = DecodingKey::from_jwk(jwk).context("invalid JWK")?;

    let expected_issuer = format!("https://login.microsoftonline.com/{}/v2.0", cfg.tenant_id);
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_audience(&[cfg.client_id.as_str()]);
    validation.set_issuer(&[expected_issuer.as_str()]);

    let decoded = decode::<EntraIdTokenClaims>(&token_resp.id_token, &decoding_key, &validation)
        .context("Entra ID token verification failed")?;

    if decoded.claims.aud != cfg.client_id {
        return Err(anyhow!("Entra ID token audience mismatch"));
    }
    if decoded.claims.nonce.as_deref() != Some(expected_nonce) {
        return Err(anyhow!("Entra ID token nonce mismatch"));
    }

    Ok(decoded.claims)
}
