//! Package format `sv.package.v1`: manifest types, canonical bytes (RFC 8785) with a
//! domain-separated Ed25519 signature, package digest, and the zip container with its guards.
//!
//! Flow for a consumer: [`unpack`] (structure, limits, file digests) then
//! [`UnverifiedPackage::verify`] with the registry's key lookup, which yields a
//! [`VerifiedPackage`]. Producers use [`pack`] (or the `sv-pack` command).

mod container;
mod error;
mod manifest;
mod sign;
mod strict;
pub mod template_import;
mod zipcheck;

pub use container::{
    KeyLookup, Limits, MANIFEST_NAME, PackageData, SIGNATURE_NAME, UnverifiedPackage, VerifiedPackage,
    has_custom_frame, pack, unpack, validate_entry_path,
};
pub use error::{ErrorCode, PackageError, Result};
pub use manifest::{
    ActionEntry, Bind, CANONICAL_REGIONS, Compat, EgressRule, ISO4217_CURRENCIES, JobSubscription, Kind, LayoutEntry,
    MAX_CONFIG_SCHEMA_BYTES, MAX_CONFIG_SCHEMA_DEPTH, MAX_CONFIG_SCHEMA_NODES, MAX_DISPLAY_LOCALES, MAX_EGRESS_RULES,
    MAX_JOB_TIMEOUT_MS, MAX_JOBS, MAX_LOCALE_BUNDLE_BYTES, MAX_LOCALE_BUNDLE_FILES, MAX_LOCALE_JSON_DEPTH,
    MAX_MANIFEST_LOCALES, MAX_MANIFEST_REGIONS, MAX_PAYMENT_CURRENCIES, MAX_PROVIDER_CACHE_TTL_SECS, MAX_PROVIDERS,
    MAX_SECRETS, MIN_JOB_TIMEOUT_MS, MIN_PROVIDER_CACHE_TTL_SECS, Manifest, PageEntry, PaymentProviderSpec,
    ProjectBlock, ProjectLabel, ProjectState, ProviderSpec, Publisher, Request, RuleEntry, SCHEMA_ID, SecretSpec,
    SiteBindingEntry, is_canonical_region, is_locale_bundle_path, is_valid_bcp47_tag, is_valid_egress_host,
    is_valid_http_header_name, is_valid_iso4217_currency, is_valid_secret_key,
};
pub use sign::{
    SIGNING_DOMAIN, canonical_bytes, generate_pkcs8, hex, key_id, keypair_from_pkcs8, package_digest, public_key,
    sha256_digest, sign, verify,
};
pub use strict::parse_manifest;
pub use template_import::{
    ALLOWED_SPDX_LICENSES, ImportOptions, ImportedPackage, TemplateFormat, import_template, import_template_to_dir,
    validate_spdx_license, write_package_dir,
};
