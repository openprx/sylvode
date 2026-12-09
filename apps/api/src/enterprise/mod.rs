//! Stage 4 Global Enterprise Readiness:
//! - Multi-Timezone (IANA validation and user/workspace settings),
//! - Multi-Currency (`fixed | dynamic`, ISO-4217 minor-unit precision, FX snapshots, and
//!   cross-currency aggregation guard),
//! - Enterprise SSO (OIDC PKCE/JWKS + SAML 2.0 + instant session revocation/deprovision),
//! - GDPR Compliance (structured data export with secret stripping + cryptographic erasure).

pub mod currency;
pub mod gdpr;
pub mod sso;
pub mod timezone;
