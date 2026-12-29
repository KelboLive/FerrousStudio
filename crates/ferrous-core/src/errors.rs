//! Error handling utilities for Ferrous Studio.
//!
//! This module provides helpers for creating descriptive, actionable error messages
//! that help agents and users understand what failed and why.

use anyhow::Result;
use std::fmt;

/// Error codes for common failure scenarios.
///
/// These codes help agents and users quickly identify the type of error
/// and suggest appropriate fixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// Configuration is invalid or missing
    Configuration,
    /// A required resource was not found
    ResourceNotFound,
    /// A resource is already in use
    ResourceBusy,
    /// An operation timed out
    Timeout,
    /// A network operation failed
    Network,
    /// A file operation failed
    FileIo,
    /// An encoding operation failed
    Encoding,
    /// A decoding operation failed
    Decoding,
    /// A capture operation failed
    Capture,
    /// An audio operation failed
    Audio,
    /// A GPU operation failed
    Gpu,
    /// An operation was cancelled
    Cancelled,
    /// An unknown error occurred
    Unknown,
}

impl ErrorCode {
    /// Get a human-readable description of the error code.
    pub fn description(&self) -> &'static str {
        match self {
            ErrorCode::Configuration => "Configuration error",
            ErrorCode::ResourceNotFound => "Resource not found",
            ErrorCode::ResourceBusy => "Resource busy",
            ErrorCode::Timeout => "Operation timed out",
            ErrorCode::Network => "Network error",
            ErrorCode::FileIo => "File I/O error",
            ErrorCode::Encoding => "Encoding error",
            ErrorCode::Decoding => "Decoding error",
            ErrorCode::Capture => "Capture error",
            ErrorCode::Audio => "Audio error",
            ErrorCode::Gpu => "GPU error",
            ErrorCode::Cancelled => "Operation cancelled",
            ErrorCode::Unknown => "Unknown error",
        }
    }

    /// Get a suggestion for how to fix the error.
    pub fn suggestion(&self) -> Option<&'static str> {
        match self {
            ErrorCode::Configuration => Some("Check your settings and try again"),
            ErrorCode::ResourceNotFound => Some("Verify the resource exists and is accessible"),
            ErrorCode::ResourceBusy => Some("Close other applications using this resource"),
            ErrorCode::Timeout => Some("Check your network connection and try again"),
            ErrorCode::Network => Some("Check your network connection and firewall settings"),
            ErrorCode::FileIo => Some("Check file permissions and disk space"),
            ErrorCode::Encoding => Some("Check encoder settings and available resources"),
            ErrorCode::Decoding => Some("Check the input file format and integrity"),
            ErrorCode::Capture => Some("Check capture device permissions and availability"),
            ErrorCode::Audio => Some("Check audio device permissions and availability"),
            ErrorCode::Gpu => Some("Check GPU drivers and available memory"),
            ErrorCode::Cancelled => None,
            ErrorCode::Unknown => None,
        }
    }
}

/// A descriptive error with context and suggestions.
#[derive(Debug)]
pub struct DescriptiveError {
    /// The error code
    pub code: ErrorCode,
    /// The error message
    pub message: String,
    /// Additional context
    pub context: Vec<String>,
    /// Suggested fix
    pub suggestion: Option<String>,
}

impl DescriptiveError {
    /// Create a new descriptive error.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            context: Vec::new(),
            suggestion: code.suggestion().map(|s| s.to_string()),
        }
    }

    /// Add context to the error.
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context.push(context.into());
        self
    }

    /// Add a custom suggestion.
    pub fn with_suggestion(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }

    /// Format the error as a string.
    pub fn format(&self) -> String {
        let mut output = format!("[{}] {}", self.code.description(), self.message);

        if !self.context.is_empty() {
            output.push_str("\n\nContext:");
            for ctx in &self.context {
                output.push_str(&format!("\n  - {}", ctx));
            }
        }

        if let Some(suggestion) = &self.suggestion {
            output.push_str(&format!("\n\nSuggestion: {}", suggestion));
        }

        output
    }
}

impl fmt::Display for DescriptiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.format())
    }
}

impl std::error::Error for DescriptiveError {}

/// Helper functions for common error scenarios.
///
/// Create a configuration error.
pub fn config_error(message: impl Into<String>) -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Configuration, message)
}

/// Create a resource not found error.
pub fn not_found_error(resource: &str) -> DescriptiveError {
    DescriptiveError::new(
        ErrorCode::ResourceNotFound,
        format!("{} not found", resource),
    )
    .with_context(format!("The {} could not be located", resource))
}

/// Create a resource busy error.
pub fn busy_error(resource: &str) -> DescriptiveError {
    DescriptiveError::new(
        ErrorCode::ResourceBusy,
        format!("{} is already in use", resource),
    )
    .with_context(format!("Another application is using {}", resource))
}

/// Create a timeout error.
pub fn timeout_error(operation: &str) -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Timeout, format!("{} timed out", operation)).with_context(
        format!("The {} operation did not complete in time", operation),
    )
}

/// Create a network error.
pub fn network_error(message: impl Into<String>) -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Network, message)
}

/// Create a file I/O error.
pub fn file_error(path: &str, operation: &str) -> DescriptiveError {
    DescriptiveError::new(
        ErrorCode::FileIo,
        format!("Failed to {} {}", operation, path),
    )
    .with_context(format!("The file operation on {} failed", path))
}

/// Create an encoding error.
pub fn encoding_error(message: impl Into<String>) -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Encoding, message)
}

/// Create a decoding error.
pub fn decoding_error(message: impl Into<String>) -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Decoding, message)
}

/// Create a capture error.
pub fn capture_error(message: impl Into<String>) -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Capture, message)
}

/// Create an audio error.
pub fn audio_error(message: impl Into<String>) -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Audio, message)
}

/// Create a GPU error.
pub fn gpu_error(message: impl Into<String>) -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Gpu, message)
}

/// Create a cancelled error.
pub fn cancelled_error() -> DescriptiveError {
    DescriptiveError::new(ErrorCode::Cancelled, "Operation was cancelled")
}

/// Extension trait for adding context to results.
pub trait ResultExt<T> {
    /// Add context to an error.
    fn context_with_code(self, code: ErrorCode, context: impl Into<String>) -> Result<T>;
}

impl<T, E> ResultExt<T> for Result<T, E>
where
    E: Into<anyhow::Error>,
{
    fn context_with_code(self, code: ErrorCode, context: impl Into<String>) -> Result<T> {
        self.map_err(|e| {
            let mut err = DescriptiveError::new(code, context);
            err.context.push(e.into().to_string());
            anyhow::Error::from(err)
        })
    }
}
