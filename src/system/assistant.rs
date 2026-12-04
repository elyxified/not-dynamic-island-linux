//! AI Assistant integration using Groq Cloud API with fallback to Gemini CLI

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::system::{config_dir, http_client, AppEvent};

#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub is_user: bool,
    pub text: String,
    pub timestamp: Instant,
}

#[derive(Clone, Debug)]
pub struct AssistantState {
    pub input: crate::ui::TextInput,
    pub is_input_active: bool,
    pub is_thinking: bool,
    pub thinking_label: Option<String>,
    pub status_reset_at: Option<Instant>,
    pub last_prompt: String,
    pub last_response: String,
    pub error_message: Option<String>,
    pub messages: Vec<ChatMessage>,
    #[allow(dead_code)]
    pub thinking_anim: f32,
    pub scroll_offset: usize,
    pub max_scroll: usize,
    pub is_groq: bool,
}

impl Default for AssistantState {
    fn default() -> Self {
        Self {
            input: crate::ui::TextInput::new(500),
            is_input_active: false,
            is_thinking: false,
            thinking_label: None,
            status_reset_at: None,
            last_prompt: String::new(),
            last_response: String::new(),
            error_message: None,
            messages: Vec::new(),
            thinking_anim: 0.0,
            scroll_offset: 0,
            max_scroll: 0,
            is_groq: has_groq_key(),
        }
    }
}

#[allow(dead_code)]
impl AssistantState {
    pub fn input_char(&mut self, c: char) {
        self.input.insert_char(c);
    }

    pub fn input_backspace(&mut self) {
        self.input.backspace();
    }

    pub fn paste_text(&mut self, text: &str) {
        self.input.insert_text(text);
    }

    pub fn start_input(&mut self) {
        self.is_input_active = true;
    }

    pub fn scroll_up(&mut self) {
        if self.scroll_offset > 0 {
            self.scroll_offset -= 1;
        }
    }

    pub fn scroll_input_left(&mut self) {
        self.input.scroll_offset = (self.input.scroll_offset - 20.0).max(0.0);
    }

    pub fn scroll_input_right(&mut self) {
        self.input.scroll_offset += 20.0;
    }

    pub fn scroll_down(&mut self) {
        if self.scroll_offset < self.max_scroll {
            self.scroll_offset += 1;
        }
    }

    pub fn commit_prompt(&mut self) -> Option<String> {
        let trimmed = self.input.text.trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        self.input.clear();
        self.is_input_active = false;
        self.last_prompt = trimmed.clone();
        self.is_thinking = true;
        self.thinking_label = None;
        self.status_reset_at = None;
        self.error_message = None;
        self.scroll_offset = 0;
        self.max_scroll = 0;
        self.messages.push(ChatMessage {
            is_user: true,
            text: trimmed.clone(),
            timestamp: Instant::now(),
        });
        if self.messages.len() > 60 {
            let excess = self.messages.len() - 60;
            self.messages.drain(0..excess);
        }
        Some(trimmed)
    }

    pub fn clear(&mut self) {
        self.input.clear();
        self.messages.clear();
        self.last_prompt.clear();
        self.last_response.clear();
        self.error_message = None;
        self.is_thinking = false;
        self.thinking_label = None;
        self.status_reset_at = None;
        self.scroll_offset = 0;
        self.max_scroll = 0;
    }

    pub fn set_thinking_status(&mut self, label: String) {
        self.is_thinking = true;
        self.thinking_label = Some(label);
        self.error_message = None;
        self.status_reset_at = None;
        self.scroll_offset = 0;
        self.max_scroll = 0;
    }

    pub fn set_action_done(&mut self, message: String, auto_reset_secs: u64) {
        self.is_thinking = false;
        self.thinking_label = None;
        self.error_message = None;
        self.last_response = message.clone();
        self.scroll_offset = 0;
        self.max_scroll = 0;
        self.status_reset_at = if auto_reset_secs > 0 {
            Some(Instant::now() + std::time::Duration::from_secs(auto_reset_secs))
        } else {
            None
        };
        self.messages.push(ChatMessage {
            is_user: false,
            text: message,
            timestamp: Instant::now(),
        });
        if self.messages.len() > 60 {
            let excess = self.messages.len() - 60;
            self.messages.drain(0..excess);
        }
    }

    pub fn set_action_error(&mut self, message: String, auto_reset_secs: u64) {
        self.is_thinking = false;
        self.thinking_label = None;
        self.error_message = Some(message.clone());
        self.last_response = message;
        self.scroll_offset = 0;
        self.max_scroll = 0;
        self.status_reset_at = if auto_reset_secs > 0 {
            Some(Instant::now() + std::time::Duration::from_secs(auto_reset_secs))
        } else {
            None
        };
    }

    pub fn check_status_reset(&mut self, now: Instant) -> bool {
        if !self.is_thinking && self.status_reset_at.map(|dl| now >= dl).unwrap_or(false) {
            self.last_response.clear();
            self.error_message = None;
            self.status_reset_at = None;
            self.scroll_offset = 0;
            self.max_scroll = 0;
            true
        } else {
            false
        }
    }

    pub fn on_reply(&mut self, response: String, error: Option<String>) {
        self.is_thinking = false;
        self.thinking_label = None;
        self.status_reset_at = None;
        self.scroll_offset = 0;
        self.is_groq = has_groq_key();
        if let Some(err) = error {
            self.error_message = Some(err.clone());
            self.last_response = err;
        } else {
            self.error_message = None;
            self.last_response = response.clone();
            self.messages.push(ChatMessage {
                is_user: false,
                text: response,
                timestamp: Instant::now(),
            });
            if self.messages.len() > 60 {
                let excess = self.messages.len() - 60;
                self.messages.drain(0..excess);
            }
        }
    }
}

pub struct AssistantManager {
    state: Arc<Mutex<AssistantState>>,
    pending_reply: Arc<Mutex<Option<(String, Option<String>)>>>,
}

impl AssistantManager {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(AssistantState::default())),
            pending_reply: Arc::new(Mutex::new(None)),
        }
    }

    pub fn submit_prompt(&self, prompt: String, history: Vec<ChatMessage>, tx: Sender<AppEvent>) {
        let trimmed = prompt.trim().to_string();
        if trimmed.is_empty() {
            return;
        }

        if let Ok(mut s) = self.state.lock() {
            s.is_thinking = true;
            s.last_prompt = trimmed.clone();
            s.error_message = None;
            s.scroll_offset = 0;
            s.max_scroll = 0;
            s.is_groq = has_groq_key();
            s.messages.push(ChatMessage {
                is_user: true,
                text: trimmed.clone(),
                timestamp: Instant::now(),
            });
        }

        let pending = Arc::clone(&self.pending_reply);
        thread::Builder::new()
            .name("AssistantWorker".to_string())
            .spawn(move || {
                let (response, error) = execute_query(&trimmed, &history);
                if let Ok(mut p) = pending.lock() {
                    *p = Some((response, error));
                }
                let _ = tx.send(AppEvent::AssistantReply);
            })
            .ok();
    }

    pub fn take_reply(&self) -> Option<(String, Option<String>)> {
        self.pending_reply.lock().ok().and_then(|mut p| p.take())
    }
}

pub fn has_groq_key() -> bool {
    load_groq_api_key().is_some()
}

pub fn load_groq_api_key() -> Option<String> {
    if let Ok(key) = std::env::var("GROQ_API_KEY") {
        let trimmed = key.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }

    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let mut search_paths = vec![
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("groq_key.txt")))
            .unwrap_or_default(),
        config_dir().join("groq_key.txt"),
    ];
    if let Some(h) = home {
        search_paths.push(h.join(".groq").join("api_key"));
        search_paths.push(h.join(".gemini").join("groq_api_key.txt"));
    }

    for path in &search_paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        if let Ok(content) = std::fs::read_to_string(path) {
            let trimmed = content.trim().to_string();
            if !trimmed.is_empty() && trimmed.starts_with("gsk_") {
                return Some(trimmed);
            }
        }
    }
    None
}

pub fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn execute_query(prompt: &str, history: &[ChatMessage]) -> (String, Option<String>) {
    if let Some(groq_key) = load_groq_api_key() {
        match execute_groq_query(&groq_key, history, prompt) {
            Ok(resp) => return (clean_markdown_for_display(&resp), None),
            Err(e) => {
                return (
                    String::new(),
                    Some(format!("⚠️ Groq API: {}. Silakan coba sesaat lagi.", e)),
                );
            }
        }
    }

    let (resp, err) = execute_gemini_query(history, prompt);
    (clean_markdown_for_display(&resp), err)
}

fn execute_groq_query(api_key: &str, history: &[ChatMessage], prompt: &str) -> Result<String, String> {
    let system_content = "Kamu adalah asisten AI Dynamic Island Linux. Berikan jawaban padat, akurat, to-the-point, dan ramah dalam 1-3 baris. Pahami typo, singkatan, slang, dan perintah bahasa Indonesia atau Inggris (wa->whatsapp, dc->discord, spoti->spotify, tele->telegram, krom->chrome, brv->brave, terminal->kitty/alacritty, steam, vlc, obs, figma, dll).\\n\\n[KLARIFIKASI PENTING]: Jika permintaan ambigu atau memiliki banyak alternatif (misal 'note', 'browser', 'terminal'): tanyakan klarifikasi 2-3 pilihan tanpa tag aksi.\\n\\n[EKSEKUSI AKSI]: Jika jelas/spesifik, sertakan SATU tag aksi di baris paling akhir:\\n[ACTION:OPEN:app_name]\\n[ACTION:EXPLORER:folder]\\n[ACTION:PLAY_MUSIC:judul artis]\\n[ACTION:MUSIC_PLAYER:brave-app|chrome-app|default]\\n[ACTION:BROWSER:browser:profile]\\n[ACTION:FILE_NEW:folder:file]\\n[ACTION:LOCK]\\n[ACTION:TODO:teks]\\n[ACTION:TIMER:menit]\\n[ACTION:MUTE]\\n[ACTION:SNIP]\\n[ACTION:WEATHER]\\n[ACTION:WEATHER_CITY:kota]";

    let mut messages_json = Vec::new();
    messages_json.push(format!(r#"{{"role":"system","content":"{}"}}"#, system_content));

    let recent_history = if history.len() > 6 {
        &history[history.len() - 6..]
    } else {
        history
    };
    for msg in recent_history {
        let role = if msg.is_user { "user" } else { "assistant" };
        let escaped = escape_json_str(&msg.text);
        if !escaped.is_empty() {
            messages_json.push(format!(r#"{{"role":"{}","content":"{}"}}"#, role, escaped));
        }
    }
    messages_json.push(format!(r#"{{"role":"user","content":"{}"}}"#, escape_json_str(prompt)));

    let json_body = format!(
        r#"{{"model":"qwen/qwen3.8-27b","messages":[{}],"max_tokens":350}}"#,
        messages_json.join(",")
    );

    let resp = http_client()
        .post("https://api.groq.com/openai/v1/chat/completions")
        .header("Authorization", format!("Bearer {}", api_key))
        .header("Content-Type", "application/json")
        .body(json_body)
        .send()
        .map_err(|e| format!("Request failed: {}", e))?;

    let resp_str = resp.text().map_err(|e| format!("Read failed: {}", e))?;
    if let Some(content) = extract_chat_completion_content(&resp_str) {
        Ok(content)
    } else if resp_str.contains("rate_limit_exceeded") {
        Err("Batas kecepatan Groq Free Tier tercapai. Coba beberapa detik lagi.".to_string())
    } else {
        Err(format!("Gagal membaca respons Groq: {}", resp_str.chars().take(120).collect::<String>()))
    }
}

pub fn extract_chat_completion_content(json: &str) -> Option<String> {
    let key = "\"content\":";
    let idx = json.find(key)?;
    let after = json[idx + key.len()..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let after_quote = &after[1..];
    let mut result = String::new();
    let mut chars = after_quote.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(escaped) = chars.next() {
                match escaped {
                    '"' => result.push('"'),
                    '\\' => result.push('\\'),
                    '/' => result.push('/'),
                    'n' => result.push('\n'),
                    'r' => result.push('\r'),
                    't' => result.push('\t'),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        if let Ok(code) = u32::from_str_radix(&hex, 16) {
                            if let Some(ch) = char::from_u32(code) {
                                result.push(ch);
                            }
                        }
                    }
                    other => {
                        result.push('\\');
                        result.push(other);
                    }
                }
            }
        } else if c == '"' {
            break;
        } else {
            result.push(c);
        }
    }
    Some(result.trim().to_string())
}

pub fn clean_markdown_for_display(text: &str) -> String {
    let mut stripped = text.to_string();
    while let Some(start) = stripped.find("<think>") {
        if let Some(rel_end) = stripped[start..].find("</think>") {
            stripped.replace_range(start..start + rel_end + 8, "");
        } else {
            stripped.truncate(start);
            break;
        }
    }
    let stripped = stripped.replace("**", "").replace("__", "").replace('`', "");
    let mut cleaned_lines = Vec::new();
    for line in stripped.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            continue;
        }
        let no_header = if trimmed.starts_with("### ") {
            &trimmed[4..]
        } else if trimmed.starts_with("## ") {
            &trimmed[3..]
        } else if trimmed.starts_with("# ") {
            &trimmed[2..]
        } else if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            let rest = &trimmed[2..];
            cleaned_lines.push(sanitize_display_chars(&format!("• {}", rest)));
            continue;
        } else {
            line
        };
        cleaned_lines.push(sanitize_display_chars(no_header));
    }
    cleaned_lines.join("\n").trim().to_string()
}

fn sanitize_display_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut skip_following_space = false;
    for ch in s.chars() {
        match ch {
            '⚠' => {
                out.push_str("[!]");
                skip_following_space = false;
            }
            '\u{23F1}' | '\u{2705}' | '\u{274C}' | '\u{FE0E}' | '\u{FE0F}' | '\u{200B}' | '\u{200D}' => {
                skip_following_space = out.is_empty() || out.ends_with(' ');
            }
            c if (c as u32) >= 0x1F000 => {
                skip_following_space = out.is_empty() || out.ends_with(' ');
            }
            ' ' if skip_following_space => {
                skip_following_space = false;
            }
            c => {
                out.push(c);
                skip_following_space = false;
            }
        }
    }
    out
}

fn execute_gemini_query(history: &[ChatMessage], prompt: &str) -> (String, Option<String>) {
    let mut history_context = String::new();
    let recent_history = if history.len() > 6 { &history[history.len() - 6..] } else { history };
    for msg in recent_history {
        let sender = if msg.is_user { "Pengguna" } else { "Asisten" };
        history_context.push_str(&format!("{}: {}\n", sender, msg.text));
    }

    let concise_prompt = if history_context.is_empty() {
        format!(
            "Jawab pertanyaan berikut secara langsung, ringkas, dan to-the-point dalam 1-3 kalimat. Jika jelas/memilih, sertakan tag aksi di baris akhir ([ACTION:OPEN:app], [ACTION:EXPLORER:folder], [ACTION:PLAY_MUSIC:lagu artis], [ACTION:TODO:teks], [ACTION:TIMER:menit]): {}",
            prompt
        )
    } else {
        format!(
            "Riwayat percakapan:\n{}\nPengguna: {}\nJawab ringkas 1-3 kalimat:",
            history_context, prompt
        )
    };

    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut cmd = Command::new("gemini");
        cmd.args(["--allowed-mcp-server-names", "none", "-p", "", "-o", "json"])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let res = match cmd.spawn() {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(concise_prompt.as_bytes());
                }
                child.wait_with_output()
            }
            Err(e) => Err(e),
        };
        let _ = tx.send(res);
    });

    match rx.recv_timeout(std::time::Duration::from_secs(18)) {
        Ok(Ok(output)) => {
            let stdout_str = String::from_utf8_lossy(&output.stdout).to_string();
            let stderr_str = String::from_utf8_lossy(&output.stderr).to_string();
            if let Some(resp) = extract_assistant_response(&stdout_str) {
                (resp, None)
            } else if !stdout_str.trim().is_empty() {
                (stdout_str.trim().to_string(), None)
            } else if !stderr_str.trim().is_empty() {
                (String::new(), Some(stderr_str.trim().to_string()))
            } else {
                (String::new(), Some("Tidak ada respons dari Gemini CLI.".to_string()))
            }
        }
        Ok(Err(e)) => (String::new(), Some(format!("Gemini CLI unavailable ({}). Set GROQ_API_KEY or groq_key.txt.", e))),
        Err(_) => (String::new(), Some("⚠️ Waktu tunggu habis (18 detik).".to_string())),
    }
}

pub fn extract_assistant_response(json: &str) -> Option<String> {
    let key = "\"response\":";
    let idx = json.find(key)?;
    let after = json[idx + key.len()..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let after_quote = &after[1..];
    let mut result = String::new();
    let mut chars = after_quote.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(escaped) = chars.next() {
                match escaped {
                    '"' => result.push('"'),
                    '\\' => result.push('\\'),
                    '/' => result.push('/'),
                    'n' => result.push('\n'),
                    'r' => result.push('\r'),
                    't' => result.push('\t'),
                    other => {
                        result.push('\\');
                        result.push(other);
                    }
                }
            }
        } else if c == '"' {
            break;
        } else {
            result.push(c);
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_chat_completion_content() {
        let sample = r#"{"id":"chatcmpl-123","choices":[{"index":0,"message":{"role":"assistant","content":"Halo! Ini jawaban dari Groq Qwen."},"finish_reason":"stop"}]}"#;
        assert_eq!(extract_chat_completion_content(sample), Some("Halo! Ini jawaban dari Groq Qwen.".to_string()));
    }

    #[test]
    fn test_clean_markdown_for_display() {
        let raw = "Buka **Settings** > **System** > **Display**.\n### Langkah 1\nPilih opsi.";
        assert_eq!(clean_markdown_for_display(raw), "Buka Settings > System > Display.\nLangkah 1\nPilih opsi.");
    }
}
