pub mod cli;
pub mod commands;
pub mod completions;
pub mod config;
pub mod error;
pub mod exec;
pub mod fs;
pub mod intent;
pub mod lock;
pub mod logging;
pub mod types;

#[cfg(test)]
mod lifecycle_tests;
