//! Video2Text Rust 后端库入口（供二进制与集成测试共用）。

pub mod api;
pub mod config;
pub mod domain;
pub mod error;
pub mod integrations;
pub mod netguard;
pub mod repositories;
pub mod services;
pub mod sse;
pub mod state;
pub mod urlnorm;
pub mod util;
