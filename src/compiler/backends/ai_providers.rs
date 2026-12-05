// Copyright 2026 Eduardo J. Barrios
// SPDX-License-Identifier: Apache-2.0

// Real text inference is deliberately separate from parsing, lowering and local simulation.
const HOSTED_AI_MAX_BYTES: usize = 1024 * 1024;
const HOSTED_AI_MAX_TOKENS: u32 = 1024;
const HOSTED_AI_MAX_RETRIES: u64 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TextProvider {
    OpenAi,
    Anthropic,
    Gemini,
    Ollama,
}

impl TextProvider {
    fn parse(identifier: &str) -> std::result::Result<(Self, &str), &'static str> {
        let (prefix, name) = identifier.split_once('/').ok_or("AI model must use a supported provider prefix")?;
        let provider = match prefix {
            "openai" => Self::OpenAi,
            "anthropic" => Self::Anthropic,
            "gemini" => Self::Gemini,
            "ollama" => Self::Ollama,
            _ => return Err("AI model needs a provider adapter; supported prefixes: local/, openai/, anthropic/, gemini/, ollama/"),
        };
        // Gemini inserts the model name in a URL path. Do not allow arbitrary
        // URLs, escapes, query parameters or additional path segments there.
        let valid = !name.is_empty() && name.len() <= 200 && name.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
                || (provider == Self::Ollama && matches!(b, b':' | b'/'))
        });
        if !valid || name == "." || name == ".." || name.contains("://") || name.starts_with('/') {
            return Err("invalid AI provider model name");
        }
        Ok((provider, name))
    }

    fn endpoint(self, model: &str) -> String {
        match self {
            Self::OpenAi => "https://api.openai.com/v1/chat/completions".into(),
            Self::Anthropic => "https://api.anthropic.com/v1/messages".into(),
            Self::Gemini => format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"),
            Self::Ollama => "http://127.0.0.1:11434/api/chat".into(),
        }
    }

    fn credential_name(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => Some("OPENAI_API_KEY"),
            Self::Anthropic => Some("ANTHROPIC_API_KEY"),
            Self::Gemini => Some("GEMINI_API_KEY"),
            Self::Ollama => None,
        }
    }

    fn headers(self) -> std::result::Result<Vec<(&'static str, String)>, &'static str> {
        let Some(name) = self.credential_name() else { return Ok(Vec::new()) };
        let key = std::env::var(name).map_err(|_| "AI provider API key is missing from the environment")?;
        if key.is_empty() || key.len() > 8192 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("AI provider API key is invalid");
        }
        Ok(match self {
            Self::OpenAi => vec![("Authorization", format!("Bearer {key}"))],
            Self::Anthropic => vec![("x-api-key", key), ("anthropic-version", "2023-06-01".into())],
            Self::Gemini => vec![("x-goog-api-key", key)],
            Self::Ollama => Vec::new(),
        })
    }

    fn payload(self, model: &str, prompt: &str, system: &str) -> JsonValue {
        let mut messages = Vec::new();
        if !system.is_empty() {
            messages.push(json!({"role": "system", "content": system}));
        }
        messages.push(json!({"role": "user", "content": prompt}));
        match self {
            Self::OpenAi => json!({"model": model, "messages": messages, "max_completion_tokens": HOSTED_AI_MAX_TOKENS, "stream": false}),
            Self::Anthropic => {
                let mut body = json!({"model": model, "messages": [{"role": "user", "content": prompt}], "max_tokens": HOSTED_AI_MAX_TOKENS, "stream": false});
                if !system.is_empty() {
                    body["system"] = json!(system);
                }
                body
            }
            Self::Gemini => {
                let mut body = json!({"contents": [{"role": "user", "parts": [{"text": prompt}]}], "generationConfig": {"maxOutputTokens": HOSTED_AI_MAX_TOKENS}});
                if !system.is_empty() {
                    body["systemInstruction"] = json!({"parts": [{"text": system}]});
                }
                body
            }
            Self::Ollama => json!({"model": model, "messages": messages, "stream": false, "options": {"num_predict": HOSTED_AI_MAX_TOKENS}}),
        }
    }

    fn extract(self, body: &JsonValue) -> std::result::Result<String, &'static str> {
        // Never surface raw provider error bodies, tool calls or hidden thinking.
        // A truncated or filtered response is not a successful text result.
        let text = match self {
            Self::OpenAi => {
                let choice = &body["choices"][0];
                if choice["finish_reason"].as_str() != Some("stop") {
                    return Err("AI provider did not finish with a complete text response");
                }
                choice["message"]["content"].as_str().map(str::to_owned)
            }
            Self::Anthropic => {
                if !matches!(body["stop_reason"].as_str(), Some("end_turn" | "stop_sequence")) {
                    return Err("AI provider did not finish with a complete text response");
                }
                body["content"].as_array().map(|blocks| blocks.iter()
                    .filter(|part| part["type"].as_str() == Some("text"))
                    .filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join(""))
            }
            Self::Gemini => {
                let candidate = &body["candidates"][0];
                if candidate["finishReason"].as_str() != Some("STOP") {
                    return Err("AI provider did not finish with a complete text response");
                }
                candidate["content"]["parts"].as_array().map(|parts| parts.iter()
                    .filter(|part| part["thought"].as_bool() != Some(true))
                    .filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join(""))
            }
            Self::Ollama => {
                if body["done"].as_bool() != Some(true) || body["done_reason"].as_str().is_some_and(|reason| reason != "stop") {
                    return Err("AI provider did not finish with a complete text response");
                }
                body["message"]["content"].as_str().map(str::to_owned)
            }
        };
        text.filter(|text| !text.trim().is_empty()).ok_or("AI provider returned no usable text")
    }
}

#[derive(Debug)]
enum ProviderFailure {
    Http(u16),
    Transport,
    InvalidBody,
    TooLarge,
}

impl ProviderFailure {
    fn retryable(&self) -> bool {
        // Retry only explicit transient HTTP statuses, never an ambiguous
        // transport failure where the request might already have been processed.
        matches!(self, Self::Http(429 | 502 | 503 | 504))
    }

    fn message(&self) -> String {
        match self {
            Self::Http(status) => format!("AI provider returned HTTP {status}"),
            Self::Transport => "AI provider connection or timeout failure".into(),
            Self::InvalidBody => "AI provider returned invalid JSON or an unreadable body".into(),
            Self::TooLarge => "AI provider response exceeds the byte limit".into(),
        }
    }
}

fn provider_http_agent() -> ureq::Agent {
    use std::time::Duration;
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .redirects(0)
        .build()
}

fn send_provider_request(
    agent: &ureq::Agent, url: &str, headers: &[(&str, String)], body: &JsonValue,
) -> std::result::Result<JsonValue, ProviderFailure> {
    use std::io::Read;
    let mut request = agent.post(url).set("Content-Type", "application/json");
    for (name, value) in headers {
        request = request.set(name, value);
    }
    let response = match request.send_string(&body.to_string()) {
        Ok(response) => response,
        Err(ureq::Error::Status(status, _)) => return Err(ProviderFailure::Http(status)),
        Err(_) => return Err(ProviderFailure::Transport),
    };
    if !(200..300).contains(&response.status()) {
        return Err(ProviderFailure::Http(response.status()));
    }
    let mut bytes = Vec::new();
    response.into_reader().take((HOSTED_AI_MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes).map_err(|_| ProviderFailure::InvalidBody)?;
    if bytes.len() > HOSTED_AI_MAX_BYTES {
        return Err(ProviderFailure::TooLarge);
    }
    serde_json::from_slice(&bytes).map_err(|_| ProviderFailure::InvalidBody)
}

#[cfg(test)]
mod provider_adapter_tests {
    use super::*;

    #[test]
    fn provider_prefixes_are_validated_and_urls_cannot_be_injected() {
        for (id, provider) in [
            ("openai/gpt-4o-mini", TextProvider::OpenAi),
            ("anthropic/claude-sonnet-4-6", TextProvider::Anthropic),
            ("gemini/gemini-2.5-flash", TextProvider::Gemini),
            ("ollama/llama3.2:latest", TextProvider::Ollama),
        ] {
            let (parsed, name) = TextProvider::parse(id).unwrap();
            assert_eq!(parsed, provider);
            assert!(!name.is_empty());
        }
        for bad in ["gemini/../x", "gemini/model?key=secret", "gemini/model%2fother",
            "openai/", "unknown/model", "ollama/http://example.com", "gemini/.."] {
            assert!(TextProvider::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(TextProvider::Ollama.endpoint("llama3.2"), "http://127.0.0.1:11434/api/chat");
        assert_eq!(TextProvider::Gemini.endpoint("gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent");
    }

    #[test]
    fn request_shapes_preserve_system_and_user_roles() {
        let openai = TextProvider::OpenAi.payload("m", "user", "system");
        assert_eq!(openai["messages"][0]["role"], "system");
        assert_eq!(openai["messages"][1]["content"], "user");
        assert_eq!(openai["max_completion_tokens"], HOSTED_AI_MAX_TOKENS);
        let anthropic = TextProvider::Anthropic.payload("m", "user", "system");
        assert_eq!(anthropic["system"], "system");
        assert_eq!(anthropic["messages"][0]["role"], "user");
        let gemini = TextProvider::Gemini.payload("m", "user", "system");
        assert_eq!(gemini["systemInstruction"]["parts"][0]["text"], "system");
        assert_eq!(gemini["contents"][0]["parts"][0]["text"], "user");
        let ollama = TextProvider::Ollama.payload("m", "user", "system");
        assert_eq!(ollama["stream"], false);
        assert_eq!(ollama["messages"][0]["content"], "system");
    }

    #[test]
    fn response_shapes_extract_only_complete_visible_text() {
        let examples = [
            (TextProvider::OpenAi, json!({"choices":[{"finish_reason":"stop","message":{"content":"hello"}}]})),
            (TextProvider::Anthropic, json!({"stop_reason":"end_turn","content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"hello"}]})),
            (TextProvider::Gemini, json!({"candidates":[{"finishReason":"STOP","content":{"parts":[{"thought":true,"text":"hidden"},{"text":"hello"}]}}]})),
            (TextProvider::Ollama, json!({"done":true,"done_reason":"stop","message":{"content":"hello"}})),
        ];
        for (provider, body) in examples {
            assert_eq!(provider.extract(&body).unwrap(), "hello");
            assert!(provider.extract(&json!({"error":{"message":"secret"}})).is_err());
        }
        assert!(TextProvider::OpenAi.extract(&json!({"choices":[{"finish_reason":"length","message":{"content":"partial"}}]})).is_err());
        assert!(TextProvider::Anthropic.extract(&json!({"stop_reason":"tool_use","content":[{"type":"text","text":"partial"}]})).is_err());
        assert!(TextProvider::Gemini.extract(&json!({"candidates":[{"finishReason":"MAX_TOKENS","content":{"parts":[{"text":"partial"}]}}]})).is_err());
        assert!(TextProvider::Ollama.extract(&json!({"done":false,"message":{"content":"partial"}})).is_err());
    }

    #[test]
    fn only_explicit_transient_statuses_can_retry() {
        for status in [429, 502, 503, 504] {
            assert!(ProviderFailure::Http(status).retryable());
        }
        for status in [301, 400, 401, 403, 404, 500] {
            assert!(!ProviderFailure::Http(status).retryable());
        }
        assert!(!ProviderFailure::Transport.retryable());
    }

    #[test]
    fn transport_posts_json_to_loopback_and_reads_response() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(&mut socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /api/chat "));
            let mut length = None;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" { break; }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
            }
            let mut bytes = vec![0; length.unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            let request: JsonValue = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(request["messages"][0]["content"], "hello");
            drop(reader);
            let body = r#"{"done":true,"message":{"content":"world"}}"#;
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        });
        let response = send_provider_request(&provider_http_agent(), &format!("http://{address}/api/chat"), &[],
            &TextProvider::Ollama.payload("m", "hello", "")).unwrap();
        assert_eq!(TextProvider::Ollama.extract(&response).unwrap(), "world");
        server.join().unwrap();
    }
}
