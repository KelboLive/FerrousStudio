//! Drain the D3D12 debug layer's stored messages so the spike can prove that
//! none of the shared-resource operations produced an error.

use std::fmt::Write;

use windows::core::Interface;
use windows::Win32::Graphics::Direct3D12::{
    ID3D12Device, ID3D12InfoQueue, D3D12_MESSAGE, D3D12_MESSAGE_SEVERITY_CORRUPTION,
    D3D12_MESSAGE_SEVERITY_ERROR, D3D12_MESSAGE_SEVERITY_WARNING,
};

pub struct DebugReport {
    pub available: bool,
    pub errors: usize,
    pub warnings: usize,
    pub lines: Vec<String>,
}

pub fn drain(device: &ID3D12Device) -> DebugReport {
    let Ok(queue) = device.cast::<ID3D12InfoQueue>() else {
        return DebugReport {
            available: false,
            errors: 0,
            warnings: 0,
            lines: vec!["D3D12 debug layer / info queue not available".into()],
        };
    };

    let mut report = DebugReport {
        available: true,
        errors: 0,
        warnings: 0,
        lines: Vec::new(),
    };

    let count = unsafe { queue.GetNumStoredMessages() };
    for i in 0..count {
        let mut len = 0usize;
        if unsafe { queue.GetMessage(i, None, &mut len) }.is_err() {
            continue;
        }
        // D3D12_MESSAGE needs pointer alignment; u64 words guarantee it.
        let words = len.div_ceil(8);
        let mut buffer = vec![0u64; words];
        let message = buffer.as_mut_ptr() as *mut D3D12_MESSAGE;
        if unsafe { queue.GetMessage(i, Some(message), &mut len) }.is_err() {
            continue;
        }
        let message = unsafe { &*message };
        let description = if message.pDescription.is_null() || message.DescriptionByteLength == 0 {
            String::new()
        } else {
            let bytes = unsafe {
                std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength)
            };
            String::from_utf8_lossy(bytes)
                .trim_end_matches(['\0', '\r', '\n'])
                .to_string()
        };
        let severity = message.Severity;
        if severity == D3D12_MESSAGE_SEVERITY_CORRUPTION || severity == D3D12_MESSAGE_SEVERITY_ERROR
        {
            report.errors += 1;
        } else if severity == D3D12_MESSAGE_SEVERITY_WARNING {
            report.warnings += 1;
        }
        let mut line = String::new();
        let _ = write!(
            line,
            "severity {} id {:?}: {}",
            severity.0, message.ID, description
        );
        report.lines.push(line);
    }
    unsafe { queue.ClearStoredMessages() };
    report
}
