//! Shared application state handed to every route.

use crate::config::Config;
use crate::email::Mailer;
use crate::hub::Hub;
use crate::security::{AllocationLimiter, BruteForceBlocker};
use sqlx::PgPool;
use std::sync::Arc;

pub struct AppState {
    pub db: PgPool,
    pub hub: Hub,
    pub config: Config,
    pub blocker: BruteForceBlocker,
    pub activation_allocations: AllocationLimiter,
    /// Per-IP budget for joining the public demo swarm.
    pub demo_allocations: AllocationLimiter,
    pub managed_swarm_allocations: AllocationLimiter,
    pub desktop_auth_allocations: AllocationLimiter,
    /// Outbound HTTPS client for sign-in provider token and user-info calls.
    pub http: reqwest::Client,
    pub mailer: Mailer,
}

pub type SharedState = Arc<AppState>;
