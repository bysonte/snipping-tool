use std::fmt::Write;

use snip_core::geometry::MonitorDescriptor;
use snip_storage::config::PrintScreenBackup;

pub struct DiagnosticInput<'a> {
    pub app_version: &'a str,
    pub os_version: &'a str,
    pub elevated: bool,
    pub capture_print_screen: bool,
    pub print_screen_backup: &'a PrintScreenBackup,
    pub live_print_screen_state: &'a PrintScreenBackup,
    pub monitors: &'a [MonitorDescriptor],
    pub recent_errors: &'a [String],
}

pub fn build_diagnostic_report(input: &DiagnosticInput<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Snipping Tool Rust Diagnostics");
    let _ = writeln!(out, "app_version: {}", input.app_version);
    let _ = writeln!(out, "os: {}", input.os_version);
    let _ = writeln!(out, "elevated_uac: {}", input.elevated);
    let _ = writeln!(out, "capture_print_screen: {}", input.capture_print_screen);
    let _ = writeln!(out, "print_screen_backup: {:?}", input.print_screen_backup);
    let _ = writeln!(
        out,
        "live_print_screen_registry: {:?}",
        input.live_print_screen_state
    );
    let _ = writeln!(out, "monitors ({}):", input.monitors.len());

    for m in input.monitors {
        let _ = writeln!(
            out,
            "  - {} | rect=({},{} -> {},{}) | dpi={}/{} | hdr={} | max_lum={:.0} | sdr_white_raw={}",
            m.device_name,
            m.rect_px.left,
            m.rect_px.top,
            m.rect_px.right,
            m.rect_px.bottom,
            m.dpi_x,
            m.dpi_y,
            m.is_hdr,
            m.max_luminance,
            m.sdr_white_level
        );
    }

    let _ = writeln!(out, "recent_errors ({}):", input.recent_errors.len());
    for err in input.recent_errors {
        let _ = writeln!(out, "  * {}", sanitize_user_paths(err));
    }

    sanitize_user_paths(&out)
}

pub fn sanitize_user_paths(raw: &str) -> String {
    let mut result = raw.to_string();
    // Redact Windows user profile paths: <Drive>:\Users\<username>\...
    result = redact_after_segment(&result, r"\Users\", '\\');
    // Redact POSIX/WSL user paths: /Users/<username>/... or /home/<username>/...
    result = redact_after_segment(&result, "/Users/", '/');
    result = redact_after_segment(&result, "/home/", '/');
    result
}

fn redact_after_segment(input: &str, marker: &str, sep: char) -> String {
    let lower_marker = marker.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0usize;

    while idx < input.len() {
        let rest_lower = input[idx..].to_ascii_lowercase();
        if let Some(pos) = rest_lower.find(&lower_marker) {
            let match_start = idx + pos;
            let name_start = match_start + marker.len();
            out.push_str(&input[idx..name_start]);
            let after_name = input[name_start..]
                .find(|c: char| c == sep || c.is_whitespace() || c == '"' || c == '\'')
                .map(|off| name_start + off)
                .unwrap_or(input.len());
            if after_name > name_start {
                out.push_str("<USER>");
            }
            idx = after_name;
        } else {
            out.push_str(&input[idx..]);
            break;
        }
    }

    out
}
