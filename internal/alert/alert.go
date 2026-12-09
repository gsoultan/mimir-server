// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server, a server that trains, serves and manages mimir models,
// created and owned by Gembit Soultan Shirazi.
// It is free to use for personal and other noncommercial purposes, for
// nonprofits, and for companies with fewer than 100 people and under
// 1,000,000 USD in yearly revenue, under the PolyForm Noncommercial and
// PolyForm Small Business licenses. Any other use needs a commercial
// license from Gembit Soultan Shirazi. See the LICENSE and LICENSING.md files
// at the root of this repository.

// Package alert tells people when something needs them, by email or
// Telegram, using settings kept in the store.
package alert

import (
	"bytes"
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/smtp"
	"strconv"
	"strings"
	"time"

	"github.com/gsoultan/mimir-server/internal/store"
)

// Email is how to send mail.
type Email struct {
	Enabled  bool     `json:"enabled"`
	Host     string   `json:"host"`
	Port     int      `json:"port"`
	Username string   `json:"username"`
	Password string   `json:"password"`
	From     string   `json:"from"`
	To       []string `json:"to"`
}

// Telegram is how to message a chat through a bot.
type Telegram struct {
	Enabled  bool   `json:"enabled"`
	BotToken string `json:"bot_token"`
	ChatID   string `json:"chat_id"`
}

// Settings keys in the store.
const (
	KeyEmail    = "alerts.email"
	KeyTelegram = "alerts.telegram"
)

// Load reads both channels' settings.
func Load(ctx context.Context, st *store.Store) (Email, Telegram, error) {
	var e Email
	var t Telegram
	if raw, err := st.GetSetting(ctx, KeyEmail); err != nil {
		return e, t, err
	} else if raw != "" {
		if err := json.Unmarshal([]byte(raw), &e); err != nil {
			return e, t, err
		}
	}
	if raw, err := st.GetSetting(ctx, KeyTelegram); err != nil {
		return e, t, err
	} else if raw != "" {
		if err := json.Unmarshal([]byte(raw), &t); err != nil {
			return e, t, err
		}
	}
	return e, t, nil
}

// Save writes both channels' settings.
func Save(ctx context.Context, st *store.Store, e Email, t Telegram) error {
	eb, _ := json.Marshal(e)
	tb, _ := json.Marshal(t)
	if err := st.SetSetting(ctx, KeyEmail, string(eb)); err != nil {
		return err
	}
	return st.SetSetting(ctx, KeyTelegram, string(tb))
}

// Notifier sends alerts through every enabled channel.
type Notifier struct {
	store  *store.Store
	log    *slog.Logger
	client *http.Client
	// TelegramAPI can be changed in tests.
	TelegramAPI string
}

// New returns a Notifier.
func New(st *store.Store, log *slog.Logger) *Notifier {
	return &Notifier{store: st, log: log, client: &http.Client{Timeout: 15 * time.Second}, TelegramAPI: "https://api.telegram.org"}
}

// Notify sends subject and body everywhere that's enabled, logging
// failures rather than returning them: alerts are best effort.
func (n *Notifier) Notify(ctx context.Context, subject, body string) {
	e, t, err := Load(ctx, n.store)
	if err != nil {
		n.log.ErrorContext(ctx, "alerts: load settings", "error", err)
		return
	}
	if e.Enabled {
		if err := SendEmail(ctx, e, subject, body); err != nil {
			n.log.ErrorContext(ctx, "alerts: email", "error", err)
		}
	}
	if t.Enabled {
		if err := n.SendTelegram(ctx, t, subject+"\n\n"+body); err != nil {
			n.log.ErrorContext(ctx, "alerts: telegram", "error", err)
		}
	}
}

// SendEmail sends one message through SMTP, with STARTTLS when the server
// offers it.
func SendEmail(ctx context.Context, e Email, subject, body string) error {
	if e.Host == "" || e.From == "" || len(e.To) == 0 {
		return errors.New("email alerts need a server, a from address and at least one to address")
	}
	port := e.Port
	if port == 0 {
		port = 587
	}
	addr := net.JoinHostPort(e.Host, strconv.Itoa(port))
	var auth smtp.Auth
	if e.Username != "" {
		auth = smtp.PlainAuth("", e.Username, e.Password, e.Host)
	}
	msg := fmt.Sprintf("From: %s\r\nTo: %s\r\nSubject: %s\r\nDate: %s\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n%s\r\n",
		e.From, strings.Join(e.To, ", "), strings.ReplaceAll(subject, "\n", " "), time.Now().Format(time.RFC1123Z), body)
	return sendMail(ctx, addr, e.Host, auth, e.From, e.To, []byte(msg))
}

// emailTimeout bounds one email from dialing to QUIT, so a mail server
// that accepts the connection and then goes quiet can't hold whoever is
// sending, such as a background job reporting a failure, forever.
const emailTimeout = 30 * time.Second

// sendMail is smtp.SendMail with a deadline on the connection: STARTTLS
// when the server offers it, then AUTH when given, MAIL, RCPT and DATA.
func sendMail(ctx context.Context, addr, host string, a smtp.Auth, from string, to []string, msg []byte) error {
	ctx, cancel := context.WithTimeout(ctx, emailTimeout)
	defer cancel()
	conn, err := (&net.Dialer{}).DialContext(ctx, "tcp", addr)
	if err != nil {
		return err
	}
	defer conn.Close()
	deadline, _ := ctx.Deadline()
	conn.SetDeadline(deadline)
	// The caller giving up ends the exchange too.
	defer context.AfterFunc(ctx, func() { conn.SetDeadline(time.Unix(1, 0)) })()
	c, err := smtp.NewClient(conn, host)
	if err != nil {
		return err
	}
	defer c.Close()
	if ok, _ := c.Extension("STARTTLS"); ok {
		if err := c.StartTLS(&tls.Config{ServerName: host}); err != nil {
			return err
		}
	}
	if a != nil {
		if ok, _ := c.Extension("AUTH"); !ok {
			return errors.New("smtp: server doesn't support AUTH")
		}
		if err := c.Auth(a); err != nil {
			return err
		}
	}
	if err := c.Mail(from); err != nil {
		return err
	}
	for _, rcpt := range to {
		if err := c.Rcpt(rcpt); err != nil {
			return err
		}
	}
	w, err := c.Data()
	if err != nil {
		return err
	}
	if _, err := w.Write(msg); err != nil {
		return err
	}
	if err := w.Close(); err != nil {
		return err
	}
	return c.Quit()
}

// SendTelegram sends one message to the configured chat.
func (n *Notifier) SendTelegram(ctx context.Context, t Telegram, text string) error {
	if t.BotToken == "" || t.ChatID == "" {
		return errors.New("telegram alerts need a bot token and a chat id")
	}
	b, _ := json.Marshal(map[string]string{"chat_id": t.ChatID, "text": text})
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, n.TelegramAPI+"/bot"+t.BotToken+"/sendMessage", bytes.NewReader(b))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/json")
	res, err := n.client.Do(req)
	if err != nil {
		return err
	}
	defer res.Body.Close()
	if res.StatusCode != http.StatusOK {
		var tg struct {
			Description string `json:"description"`
		}
		json.NewDecoder(io.LimitReader(res.Body, 4096)).Decode(&tg)
		if tg.Description == "" {
			tg.Description = res.Status
		}
		return fmt.Errorf("telegram: %s", tg.Description)
	}
	return nil
}
