//! Dashboard users, sessions, 2FA secrets and OIDC identities. Callers import the submodule
//! they need (`db::users`, `db::sessions`, ...).
//! Production account creation/role/deletion enters the private lifecycle
//! protocol. Legacy pool writers in users.rs are retained without production
//! callers; they must not be used to bypass that protocol.

pub mod identities;
pub(crate) mod lifecycle;
pub mod sessions;
pub mod totp;
pub mod users;

#[cfg(test)]
mod policy_publisher_tests;
