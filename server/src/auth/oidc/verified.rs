//! Shared, verified OIDC identity boundary. No account, role, dashboard cookie,
//! device identity or network access is created here. Provider extensions must
//! be decoded by the maintained verifier, not from an unverified JWT payload.
use anyhow::{anyhow, Result};
use openidconnect::{core::*, AdditionalClaims, EmptyExtraTokenFields};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct ProviderClaims {
    #[serde(default, deserialize_with = "groups")]
    pub groups: Vec<String>,
}
impl AdditionalClaims for ProviderClaims {}

fn groups<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    struct Groups;
    impl<'de> serde::de::Visitor<'de> for Groups {
        type Value = Vec<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("up to 64 bounded group names")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut result = Vec::new();
            while let Some(value) = seq.next_element::<String>()? {
                if result.len() >= 64
                    || value.is_empty()
                    || value.len() > 256
                    || value.chars().any(char::is_control)
                {
                    return Err(serde::de::Error::custom("invalid group claim"));
                }
                result.push(value);
            }
            Ok(result)
        }
    }
    deserializer.deserialize_seq(Groups)
}

pub(super) type ProviderIdTokenClaims =
    openidconnect::IdTokenClaims<ProviderClaims, CoreGenderClaim>;
pub(super) type ProviderIdToken = openidconnect::IdToken<
    ProviderClaims,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm,
>;
type Fields = openidconnect::IdTokenFields<
    ProviderClaims,
    EmptyExtraTokenFields,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm,
>;
type TokenResponse = openidconnect::StandardTokenResponse<Fields, CoreTokenType>;
type ProviderClient = openidconnect::Client<
    ProviderClaims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    openidconnect::StandardErrorResponse<CoreErrorResponseType>,
    TokenResponse,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    oauth2::EndpointSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointMaybeSet,
    oauth2::EndpointMaybeSet,
>;

/// Only an actual checked exchange constructs this identity. Never Deserialize
/// it from a caller or return provider access/refresh/ID tokens to the browser.
pub(crate) struct VerifiedLogin {
    pub issuer: String,
    pub subject: String,
    pub preferred_username: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
    pub groups: Vec<String>,
}

pub(crate) async fn exchange(
    cfg: &super::OidcConfig,
    code: String,
    nonce: String,
    redirect: &str,
    pkce: Option<String>,
) -> Result<VerifiedLogin> {
    let metadata = super::discover_provider_metadata(cfg)
        .await
        .map_err(|_| anyhow!("OIDC discovery failed"))?;
    let client = ProviderClient::from_provider_metadata(
        metadata,
        openidconnect::ClientId::new(cfg.client_id.clone()),
        Some(openidconnect::ClientSecret::new(cfg.client_secret.clone())),
    )
    .set_redirect_uri(openidconnect::RedirectUrl::new(redirect.to_owned())?);
    let mut request = client
        .exchange_code(openidconnect::AuthorizationCode::new(code))
        .map_err(|_| anyhow!("OIDC code exchange is unavailable"))?;
    if let Some(verifier) = pkce {
        request = request.set_pkce_verifier(openidconnect::PkceCodeVerifier::new(verifier));
    }
    let token = request
        .request_async(&super::http_client::async_http_client)
        .await
        .map_err(|_| anyhow!("OIDC token exchange failed"))?;
    let id_token: &ProviderIdToken = token
        .extra_fields()
        .id_token()
        .ok_or_else(|| anyhow!("OIDC ID token is missing"))?;
    let verifier = client.id_token_verifier();
    let nonce = openidconnect::Nonce::new(nonce);
    let claims: &ProviderIdTokenClaims = id_token
        .claims(&verifier, &nonce)
        .map_err(|_| anyhow!("OIDC identity verification failed"))?;
    // Check at_hash when the provider supplies it, using the library's verified
    // signing key and algorithm. No custom JWT or token-hash implementation.
    if let Some(expected) = claims.access_token_hash() {
        use openidconnect::OAuth2TokenResponse;
        let actual = openidconnect::AccessTokenHash::from_token(
            token.access_token(),
            id_token.signing_alg()?,
            id_token.signing_key(&verifier)?,
        )?;
        if actual != *expected {
            return Err(anyhow!("OIDC access token binding failed"));
        }
    }
    Ok(VerifiedLogin {
        issuer: claims.issuer().url().to_string(),
        subject: claims.subject().as_str().to_owned(),
        preferred_username: claims.preferred_username().map(|s| s.to_string()),
        email: claims.email().map(|e| e.as_str().to_owned()),
        name: claims
            .name()
            .and_then(|n| n.get(None).map(|s| s.to_string())),
        groups: claims.additional_claims().groups.clone(),
    })
}
