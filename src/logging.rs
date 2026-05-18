use crate::cli::OutputFormat;
use std::path::PathBuf;
use tracing_subscriber::prelude::*;
use tracing_subscriber::EnvFilter;

pub fn init(format: &OutputFormat) {
    let log_dir = log_directory();
    let _ = std::fs::create_dir_all(&log_dir);

    let file_appender = tracing_appender::rolling::daily(&log_dir, "bench.log");

    // File: always JSON, always DEBUG level
    let file_layer = tracing_subscriber::fmt::layer()
        .json()
        .with_writer(file_appender);

    // Stderr: only for human format, WARN+ by default, configurable via BENCH_LOG
    let stderr_layer = match format {
        OutputFormat::Human => Some(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(
                    EnvFilter::try_from_env("BENCH_LOG")
                        .unwrap_or_else(|_| EnvFilter::new("warn")),
                ),
        ),
        OutputFormat::Json => None,
    };

    tracing_subscriber::registry()
        .with(file_layer)
        .with(stderr_layer)
        .init();
}

fn log_directory() -> PathBuf {
    if let Ok(state_home) = std::env::var("XDG_STATE_HOME") {
        PathBuf::from(state_home).join("bench").join("logs")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("bench")
            .join("logs")
    } else {
        PathBuf::from("/tmp").join("bench").join("logs")
    }
}
