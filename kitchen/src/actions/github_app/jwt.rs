use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use laravel::time::Timestamp;
use ring::rand::SystemRandom;
use ring::rsa::KeyPair;
use ring::signature::RSA_PKCS1_SHA256;
use serde_json::json;

use crate::models::GitHubApp;

/// GitHub accepts a JWT for at most ten minutes. The start is set a minute back, as GitHub
/// advises, for a clock that runs ahead of GitHub's.
const BACKDATED_SECONDS: i64 = 60;
const VALID_SECONDS: i64 = 8 * 60;

/// A JSON Web Token that says "I am this App", signed with its private key. GitHub takes it on
/// the `/app` endpoints, which is where an installation token comes from.
pub fn app_jwt(app: &GitHubApp) -> laravel::Result<String> {
    let key = key_pair(&app.private_key)?;
    let now = Timestamp::from(laravel::now()).as_second();
    let header = URL_SAFE_NO_PAD.encode(json!({ "alg": "RS256", "typ": "JWT" }).to_string());
    let claims = URL_SAFE_NO_PAD.encode(
        json!({
            "iat": now - BACKDATED_SECONDS,
            "exp": now + VALID_SECONDS,
            "iss": app.app_id.to_string(),
        })
        .to_string(),
    );
    let signed = format!("{header}.{claims}");

    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .map_err(|_| laravel::Error::msg("the GitHub App's private key could not sign"))?;

    Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

/// Reads an RSA private key from PEM. GitHub hands out PKCS#1 (`BEGIN RSA PRIVATE KEY`); PKCS#8
/// (`BEGIN PRIVATE KEY`) is read too.
pub fn key_pair(pem: &str) -> laravel::Result<KeyPair> {
    let unreadable = || laravel::Error::msg("the GitHub App's private key is not an RSA key in PEM");
    let pkcs8 = pem.contains("-----BEGIN PRIVATE KEY-----");
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let der = STANDARD.decode(body).map_err(|_| unreadable())?;

    if pkcs8 {
        KeyPair::from_pkcs8(&der)
    } else {
        KeyPair::from_der(&der)
    }
    .map_err(|_| unreadable())
}
