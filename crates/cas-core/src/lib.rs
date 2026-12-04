mod auth;
pub mod chat;
mod error;
mod fsutil;
mod locale;
mod manager;
mod model;
mod paths;
mod pricing;
mod process;
mod remote;
mod usage;
mod usage_auth;

pub use error::{CasError, Result};
pub use locale::ui_is_chinese;
pub use manager::Cas;
pub use model::{
    AccountChoice, AccountRecord, AccountStatus, AccountStatusSnapshot, AccountTestResult,
    AuthIdentity, BrowserLogin, CreditBalance, CurrentAccount, DeviceLogin, ProcessInfo, Registry,
    RemoveActiveResult, SwitchResult, UsageWindow,
};
pub use paths::CasPaths;
pub use pricing::{
    LongContextRate, ModelPriceSummary, ModelRate, PRICING_AS_OF, PricingModeSummary,
    PricingSummary, ResponsePrice, ServiceTierRates, TierRate, TokenMultipliers, UnpricedGroup,
    rate_for_model, rate_for_model_in_mode,
};
pub use remote::initialize_http_client;
pub use usage::{
    ModelUsage, PricingMode, SessionUsage, TierUsage, TokenCounts, UsageRecord, UsageReport,
    UsageSource, UsageTimeRange, scan_codex_usage, scan_codex_usage_in_range,
};
