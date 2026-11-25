mod command;
mod config;
mod database;
mod paths;
pub mod provider;
pub mod router;
pub mod session;
pub mod settings;
pub mod sqlite;
mod state;
pub use askoala_protocol::view;

pub use command::{CommandRequest, WindowAction};
pub use config::{
    AppConfig, AppearanceConfig, AppearanceMode, ClipboardConfig, ConfigError, PluginsConfig,
    WindowConfig,
};
pub use database::{Database, SCHEMA_VERSION};
pub use paths::AppPaths;
pub use state::{WindowStep, plan as plan_window};
