//! Chat apps as another way to talk to the assistant: an admin messages a bot from their phone, and that is the
//! same as typing in the admin's chat box.
//!
//! Each platform is a module that speaks its service's own published protocol and nothing more: `weixin`
//! (Tencent's iLink Bot API, signed in to by scanning a QR code) and `telegram` (the Bot API). They know nothing
//! of conversations, admins or consent; what a message becomes is decided in `link`, which ties one chat-app
//! account to one admin and runs the worker that waits for its messages.
//!
//! The other platforms (`feishu`, `slack`, `dingtalk`, `wecom`, `whatsapp`, `line`, `discord`, `qq`) are not
//! asked: they call in, each to its connection's own address, and `hooked` is what they share.

pub mod assist;
pub mod dingtalk;
pub mod discord;
pub mod feishu;
pub mod hooked;
pub mod line;
pub mod link;
pub mod qq;
pub mod signin;
pub mod slack;
pub mod telegram;
pub mod wecom;
pub mod weixin;
pub mod whatsapp;

/// What a call to a platform failed with, as far as it changes what to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// The sign-in is no longer good: stop, and ask the person to connect again.
    SignedOut,
    /// Asked too often: wait this many seconds before the next call.
    Slow(u64),
    /// Anything else, in words for a person. The connection is kept and the call may be tried again.
    Other(String),
}

impl Fault {
    pub(crate) fn net(e: reqwest::Error) -> Fault {
        // The address may hold a bot's token: an error is reported without it.
        Fault::Other(format!("连不上：{}", e.without_url()))
    }
}

/// `text` in pieces of at most `max` characters, cut at the end of a paragraph where there is one, else of a line,
/// else of a sentence, else anywhere. Chat apps refuse longer messages, and none of them joins pieces back.
pub fn split(text: &str, max: usize) -> Vec<String> {
    let mut out = vec![];
    let mut rest = text.trim();
    while rest.chars().count() > max {
        let end = rest.char_indices().nth(max).map_or(rest.len(), |(i, _)| i);
        let window = &rest[..end];
        // Not in the first third: a cut that early would send a scrap.
        let floor = window.char_indices().nth(max / 3).map_or(0, |(i, _)| i);
        let at = ["\n\n", "\n", "。", ". ", "！", "？", "；", "，", " "]
            .iter()
            .find_map(|mark| window.rfind(mark).filter(|i| *i >= floor).map(|i| i + mark.len()))
            .unwrap_or(end);
        out.push(rest[..at].trim_end().to_string());
        rest = rest[at..].trim_start();
    }
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    out
}

/// `text` as a QR code, drawn as an SVG a page can show: what a phone scans to sign in or to open a link.
pub fn qr_svg(text: &str) -> Result<String, String> {
    let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).map_err(|_| "这段内容太长，画不成二维码。".to_string())?;
    // Four modules of quiet margin on every side, as scanners expect.
    let (size, margin) = (code.size(), 4);
    let mut path = String::new();
    for y in 0..size {
        for x in 0..size {
            if code.get_module(x, y) {
                path.push_str(&format!("M{},{}h1v1h-1z", x + margin, y + margin));
            }
        }
    }
    let side = size + margin * 2;
    Ok(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {side} {side}\" shape-rendering=\"crispEdges\" role=\"img\"><rect width=\"100%\" height=\"100%\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_answer_is_cut_where_a_reader_would_pause() {
        assert_eq!(split("  短的  ", 10), ["短的"]);
        assert!(split("", 10).is_empty());
        let text = format!("{}\n\n{}", "第一段。".repeat(5), "第二段。".repeat(5));
        assert_eq!(split(&text, 24), ["第一段。".repeat(5), "第二段。".repeat(5)], "at the paragraph");
        // No paragraph to cut at: the end of a sentence.
        let pieces = split(&"一句话。".repeat(10), 18);
        assert!(pieces.iter().all(|p| p.chars().count() <= 18 && p.ends_with('。')), "{pieces:?}");
        assert_eq!(pieces.concat(), "一句话。".repeat(10));
        // Nothing to cut at: anywhere, and nothing is lost.
        let pieces = split(&"字".repeat(25), 10);
        assert_eq!(pieces.iter().map(|p| p.chars().count()).collect::<Vec<_>>(), [10, 10, 5]);
    }

    #[test]
    fn a_qr_code_is_a_square_of_dark_modules_on_white() {
        let svg = qr_svg("https://example.com/pair?code=abc").unwrap();
        assert!(svg.starts_with("<svg") && svg.contains("fill=\"#fff\"") && svg.matches("h1v1h-1z").count() > 100);
        assert!(qr_svg(&"长".repeat(4000)).is_err(), "too long to draw is said, not drawn wrong");
    }
}
