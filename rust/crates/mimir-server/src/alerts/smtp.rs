// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Sends one email as Go's net/smtp does, in the same steps and with the
//! same refusals: EHLO (or HELO), STARTTLS when the server offers it, then
//! AUTH PLAIN when there is a user, MAIL, RCPT and DATA.

use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use kinetio_http_tls::ClientConfig;

use crate::outbound::stream::Stream;
use crate::outbound::{dial, trusted, words, Reach};

/// The bound on one email from dialing to QUIT, so a mail server that
/// accepts the connection and then goes quiet can't hold whoever is
/// sending forever.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The most a server may say at once.
const MAX_REPLY: usize = 64 * 1024;

pub struct Login<'a> {
    pub user: &'a str,
    pub password: &'a str,
}

/// An email and how to send it.
pub struct Mail<'a> {
    pub host: &'a str,
    pub port: u16,
    pub login: Option<Login<'a>>,
    pub from: &'a str,
    pub to: &'a [String],
    /// The headers and the text.
    pub message: &'a str,
}

/// Sends `mail`, trusting the machine's certificates unless told which.
pub async fn send(mail: &Mail<'_>, trust: Option<ClientConfig>) -> Result<(), String> {
    kinetio::time::timeout(TIMEOUT, exchange(mail, trust))
        .await
        .unwrap_or_else(|_| Err("i/o timeout".into()))
}

async fn exchange(mail: &Mail<'_>, trust: Option<ClientConfig>) -> Result<(), String> {
    let tcp = dial(mail.host, mail.port, Reach::Anywhere, TIMEOUT)
        .await
        .map_err(|e| e.to_string())?;
    let mut s = Session {
        stream: Stream::plain(tcp),
        got: Vec::new(),
        offers: Vec::new(),
        sealed: false,
    };
    s.reply(220).await?;
    s.hello().await?;
    if s.offer("STARTTLS").is_some() {
        s.start_tls(mail.host, trust).await?;
    }
    if let Some(login) = &mail.login {
        s.sign_in(mail.host, login).await?;
    }
    s.envelope(mail).await?;
    s.say("DATA", 354).await?;
    s.stream
        .write_all(dotted(mail.message))
        .await
        .map_err(|e| words(&e))?;
    s.reply(250).await?;
    s.say("QUIT", 221).await?;
    s.stream.close().await;
    Ok(())
}

/// A conversation with a mail server.
struct Session {
    stream: Stream,
    got: Vec<u8>,
    /// What the server says it can do: a name and its details.
    offers: Vec<(String, String)>,
    sealed: bool,
}

impl Session {
    fn offer(&self, name: &str) -> Option<&str> {
        self.offers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, details)| details.as_str())
    }

    /// Sends one line and reads the answer, which should have `code`: a
    /// whole one, or its first digits, as net/textproto takes it.
    async fn say(&mut self, line: &str, code: u32) -> Result<String, String> {
        one_line(line)?;
        self.stream
            .write_all(format!("{line}\r\n").into_bytes())
            .await
            .map_err(|e| words(&e))?;
        self.reply(code).await
    }

    /// Reads an answer: its text, lines apart by newlines.
    async fn reply(&mut self, code: u32) -> Result<String, String> {
        let mut text = String::new();
        loop {
            let line = self.line().await?;
            let more = match line.as_bytes().get(3) {
                Some(b' ') => false,
                Some(b'-') => true,
                _ => return Err(format!("short response: {line}")),
            };
            let number: u32 = line
                .get(..3)
                .filter(|c| c.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|c| c.parse().ok())
                .filter(|n| *n >= 100)
                .ok_or_else(|| format!("invalid response code: {line}"))?;
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(line.get(4..).unwrap_or(""));
            if text.len() > MAX_REPLY {
                return Err("the mail server's answer is too long".into());
            }
            if more {
                continue;
            }
            let expected = match code {
                0..=9 => number / 100 == code,
                10..=99 => number / 10 == code,
                _ => number == code,
            };
            return if expected {
                Ok(text)
            } else {
                Err(format!("{number:03} {text}"))
            };
        }
    }

    async fn line(&mut self) -> Result<String, String> {
        loop {
            if let Some(end) = self.got.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.got.drain(..=end).collect();
                return Ok(String::from_utf8_lossy(&line)
                    .trim_end_matches(['\r', '\n'])
                    .to_owned());
            }
            if self.got.len() > MAX_REPLY {
                return Err("the mail server's answer is too long".into());
            }
            match self.stream.read(&mut self.got).await {
                Ok(0) if self.got.is_empty() => return Err("EOF".into()),
                Ok(0) => return Err("unexpected EOF".into()),
                Ok(_) => {}
                Err(e) => return Err(words(&e)),
            }
        }
    }

    /// Introduces this side, and learns what the server can do.
    async fn hello(&mut self) -> Result<(), String> {
        self.offers.clear();
        match self.say("EHLO localhost", 250).await {
            Ok(text) => {
                self.offers = text
                    .lines()
                    .skip(1)
                    .map(|l| {
                        let (name, details) = l.split_once(' ').unwrap_or((l, ""));
                        (name.to_owned(), details.to_owned())
                    })
                    .collect();
                Ok(())
            }
            Err(_) => self.say("HELO localhost", 250).await.map(drop),
        }
    }

    async fn start_tls(&mut self, host: &str, trust: Option<ClientConfig>) -> Result<(), String> {
        self.say("STARTTLS", 220).await?;
        // Anything sent before the handshake is not the server's word.
        self.got.clear();
        let trust = match trust {
            Some(trust) => trust,
            None => trusted().map_err(|e| e.to_string())?,
        };
        self.stream
            .secure(&trust, host)
            .await
            .map_err(|e| e.to_string())?;
        self.sealed = true;
        self.hello().await
    }

    async fn sign_in(&mut self, host: &str, login: &Login<'_>) -> Result<(), String> {
        if self.offer("AUTH").is_none() {
            return Err("smtp: server doesn't support AUTH".into());
        }
        // A password goes over TLS, or stays on this machine.
        if !self.sealed && !matches!(host, "localhost" | "127.0.0.1" | "::1") {
            return Err("unencrypted connection".into());
        }
        let secret = STANDARD.encode(format!("\0{}\0{}", login.user, login.password));
        let line = format!("AUTH PLAIN {secret}\r\n");
        self.stream
            .write_all(line.into_bytes())
            .await
            .map_err(|e| words(&e))?;
        self.reply(235).await.map(drop)
    }

    async fn envelope(&mut self, mail: &Mail<'_>) -> Result<(), String> {
        let mut from = format!("MAIL FROM:<{}>", mail.from);
        if self.offer("8BITMIME").is_some() {
            from.push_str(" BODY=8BITMIME");
        }
        if self.offer("SMTPUTF8").is_some() {
            from.push_str(" SMTPUTF8");
        }
        self.say(&from, 250).await?;
        for to in mail.to {
            self.say(&format!("RCPT TO:<{to}>"), 25).await?;
        }
        Ok(())
    }
}

fn one_line(line: &str) -> Result<(), String> {
    if line.contains(['\r', '\n']) {
        return Err("smtp: A line must not contain CR or LF".into());
    }
    Ok(())
}

/// The message as DATA wants it: CRLF at every line's end, a dot doubled
/// where it starts a line, and a dot alone at the end.
fn dotted(message: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(message.len() + 64);
    let mut before = b'\n';
    for b in message.bytes() {
        if before == b'\n' && b == b'.' {
            out.push(b'.');
        }
        if b == b'\n' && before != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        before = b;
    }
    if before != b'\n' {
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_dotted_as_go_dots_it() {
        assert_eq!(dotted("a\n.b\r\n..c"), b"a\r\n..b\r\n...c\r\n.\r\n");
        assert_eq!(dotted("a\r\n"), b"a\r\n.\r\n");
        assert_eq!(dotted("."), b"..\r\n.\r\n");
    }

    #[test]
    fn a_line_break_in_an_address_is_refused() {
        assert!(one_line("MAIL FROM:<a@b.c\r\nRCPT TO:<x@y.z>>").is_err());
        assert!(one_line("MAIL FROM:<a@b.c>").is_ok());
    }
}
