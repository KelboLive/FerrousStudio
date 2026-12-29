//! Example: Understanding the error handling system.
//!
//! This example shows how to use the descriptive error types and helpers
//! to create actionable error messages.

use ferrous_core::errors::{
    audio_error, busy_error, cancelled_error, config_error, file_error, gpu_error, network_error,
    not_found_error, timeout_error,
};

fn main() {
    println!("Ferrous Studio Error Handling Examples\n");
    println!("=======================================\n");

    // Example 1: Configuration error
    let config_err = config_error("Invalid video settings");
    println!("1. Configuration Error:");
    println!("{}", config_err.format());
    println!();

    // Example 2: Resource not found
    let not_found = not_found_error("recording device");
    println!("2. Resource Not Found:");
    println!("{}", not_found.format());
    println!();

    // Example 3: Resource busy
    let busy = busy_error("audio device");
    println!("3. Resource Busy:");
    println!("{}", busy.format());
    println!();

    // Example 4: Timeout
    let timeout = timeout_error("network connection");
    println!("4. Timeout:");
    println!("{}", timeout.format());
    println!();

    // Example 5: File I/O error
    let file_err = file_error("/path/to/recording.mkv", "write");
    println!("5. File I/O Error:");
    println!("{}", file_err.format());
    println!();

    // Example 6: Network error with custom context
    let network_err = network_error("Failed to connect to stream server")
        .with_context("Server: rtmp://live.example.com/live")
        .with_context("Attempted 3 times");
    println!("6. Network Error with Context:");
    println!("{}", network_err.format());
    println!();

    // Example 7: GPU error with custom suggestion
    let gpu_err = gpu_error("Out of video memory")
        .with_suggestion("Close other applications or reduce video quality");
    println!("7. GPU Error with Custom Suggestion:");
    println!("{}", gpu_err.format());
    println!();

    // Example 8: Cancelled operation
    let cancelled = cancelled_error();
    println!("8. Cancelled Operation:");
    println!("{}", cancelled.format());
    println!();

    // Example 9: Audio error
    let audio_err = audio_error("Audio device not found");
    println!("9. Audio Error:");
    println!("{}", audio_err.format());
    println!();

    println!("All error examples completed!");
}
