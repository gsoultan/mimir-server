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

package runtime

import (
	"context"
	"fmt"
	"slices"
	"strings"
)

// Message is one turn of a chat.
type Message struct {
	// Role is "system", "user" or "assistant".
	Role    string
	Content string
}

// Roles of a chat message.
const (
	RoleSystem    = "system"
	RoleUser      = "user"
	RoleAssistant = "assistant"
)

// chatFormat is how one family of models expects a chat written out: the
// markers around each turn, and where the model's answer starts. A model
// file's chat template is data that is never run (it was a Jinja template
// in GGUF, and running one was CVE-2024-34359); its markers only pick one
// of these fixed formats.
type chatFormat struct {
	name string
	// turn writes one message.
	turn func(role, content string) string
	// reply opens the assistant's turn the model writes.
	reply string
	// stop ends the answer early when the model writes it as text.
	stop []string
	// system says whether the format has a system turn; without one the
	// instructions go in front of the first user message.
	system bool
}

var (
	chatML = chatFormat{
		name:   "chatml",
		turn:   func(r, c string) string { return "<|im_start|>" + r + "\n" + c + "<|im_end|>\n" },
		reply:  "<|im_start|>assistant\n",
		stop:   []string{"<|im_end|>", "<|im_start|>"},
		system: true,
	}
	// qwen3Chat is ChatML with Qwen 3's thinking turned off, as its
	// template does for enable_thinking=false: each answer opens with an
	// empty thought, so the model answers at once.
	qwen3Chat = chatFormat{
		name: "qwen3",
		turn: func(r, c string) string {
			if r == RoleAssistant {
				return "<|im_start|>assistant\n<think>\n\n</think>\n\n" + c + "<|im_end|>\n"
			}
			return "<|im_start|>" + r + "\n" + c + "<|im_end|>\n"
		},
		reply:  "<|im_start|>assistant\n<think>\n\n</think>\n\n",
		stop:   []string{"<|im_end|>", "<|im_start|>"},
		system: true,
	}
	// phi4Chat is Phi 4's ChatML, with <|im_sep|> after the role.
	phi4Chat = chatFormat{
		name:   "phi4",
		turn:   func(r, c string) string { return "<|im_start|>" + r + "<|im_sep|>" + c + "<|im_end|>" },
		reply:  "<|im_start|>assistant<|im_sep|>",
		stop:   []string{"<|im_end|>", "<|im_start|>"},
		system: true,
	}
	// phi3Chat is Phi 3's and Phi 4 mini's, Zephyr's markers with turns
	// that end in <|end|>.
	phi3Chat = chatFormat{
		name:   "phi3",
		turn:   func(r, c string) string { return "<|" + r + "|>\n" + c + "<|end|>\n" },
		reply:  "<|assistant|>\n",
		stop:   []string{"<|end|>", "<|user|>", "<|system|>", "<|endoftext|>"},
		system: true,
	}
	llama3Chat = chatFormat{
		name: "llama3",
		turn: func(r, c string) string {
			return "<|start_header_id|>" + r + "<|end_header_id|>\n\n" + c + "<|eot_id|>"
		},
		reply:  "<|start_header_id|>assistant<|end_header_id|>\n\n",
		stop:   []string{"<|eot_id|>", "<|start_header_id|>"},
		system: true,
	}
	zephyrChat = chatFormat{
		name:   "zephyr",
		turn:   func(r, c string) string { return "<|" + r + "|>\n" + c + "</s>\n" },
		reply:  "<|assistant|>\n",
		stop:   []string{"</s>", "<|user|>", "<|system|>"},
		system: true,
	}
	instChat = chatFormat{
		name: "inst",
		turn: func(r, c string) string {
			if r == RoleUser {
				return "[INST] " + c + " [/INST]"
			}
			return " " + c + "</s>"
		},
		stop: []string{"</s>", "[INST]"},
	}
	gemmaChat = chatFormat{
		name: "gemma",
		turn: func(r, c string) string {
			if r == RoleAssistant {
				r = "model"
			}
			return "<start_of_turn>" + r + "\n" + c + "<end_of_turn>\n"
		},
		reply: "<start_of_turn>model\n",
		stop:  []string{"<end_of_turn>", "<start_of_turn>"},
	}
	plainChat = chatFormat{
		name: "plain",
		turn: func(r, c string) string {
			switch r {
			case RoleSystem:
				return c + "\n\n"
			case RoleUser:
				return "User: " + c + "\n"
			}
			return "Assistant: " + c + "\n"
		},
		reply:  "Assistant:",
		stop:   []string{"\nUser:", "\nAssistant:"},
		system: true,
	}
)

// formatOf picks the chat format from a model's chat template, or, when it
// has none, from the marker tokens in its vocabulary.
func formatOf(template string, vocab []string) chatFormat {
	has := func(marker string) bool {
		return strings.Contains(template, marker) || (template == "" && slices.Contains(vocab, marker))
	}
	switch {
	case has("<|im_sep|>"):
		return phi4Chat
	case has("<|im_start|>") && strings.Contains(template, "enable_thinking"):
		return qwen3Chat
	case has("<|im_start|>"):
		return chatML
	case has("<|start_header_id|>"):
		return llama3Chat
	case has("<start_of_turn>"):
		return gemmaChat
	case strings.Contains(template, "<|user|>") && strings.Contains(template, "<|end|>"):
		return phi3Chat
	case strings.Contains(template, "<|user|>"):
		return zephyrChat
	case strings.Contains(template, "[INST]"):
		return instChat
	}
	return plainChat
}

// render writes a chat out in format f, ending where the model's answer
// starts.
func (f chatFormat) render(msgs []Message) string {
	var b strings.Builder
	var pending string // instructions for a format without a system turn
	for _, m := range msgs {
		c := m.Content
		switch {
		case m.Role == RoleSystem && !f.system:
			pending = c
			continue
		case m.Role == RoleUser && pending != "":
			c, pending = pending+"\n\n"+c, ""
		}
		b.WriteString(f.turn(m.Role, c))
	}
	b.WriteString(f.reply)
	return b.String()
}

// ChatFormat names the chat format the model is written to in: chatml,
// qwen3, phi4, llama3, zephyr, phi3, inst, gemma or plain.
func (lm *LanguageModel) ChatFormat() string { return lm.chat.name }

// Chat writes the model's next turn in a chat. msgs must end with a user
// message; a system message, if any, comes first. It fails with
// ErrBadInput for a chat that doesn't fit the model's context.
func (lm *LanguageModel) Chat(ctx context.Context, msgs []Message, s Sampling) (Generation, error) {
	if len(msgs) == 0 || msgs[len(msgs)-1].Role != RoleUser {
		return Generation{}, fmt.Errorf("%w: a chat must end with a user message", ErrBadInput)
	}
	for i, m := range msgs {
		switch {
		case m.Role == RoleSystem && i != 0:
			return Generation{}, fmt.Errorf("%w: only the first message can be the instructions", ErrBadInput)
		case m.Role != RoleSystem && m.Role != RoleUser && m.Role != RoleAssistant:
			return Generation{}, fmt.Errorf("%w: a message's role is system, user or assistant, not %q", ErrBadInput, m.Role)
		}
	}
	s.Stop = append(slices.Clone(s.Stop), lm.chat.stop...)
	s.special = true
	return lm.Generate(ctx, lm.chat.render(msgs), s)
}

// ChatTokens returns the tokens of a chat as the model reads it, written
// in its chat format, and which of them are the assistant's answers: the
// tokens a fine-tune learns to write, each answer up to and including the
// marker that ends its turn. Unlike Chat, it takes any order of user and
// assistant messages.
func (lm *LanguageModel) ChatTokens(msgs []Message) (ids []int32, learn []bool) {
	f := lm.chat
	add := func(text string, learned bool) {
		t := lm.encodeFrom(text, true, false)
		ids = append(ids, t...)
		for range t {
			learn = append(learn, learned)
		}
	}
	ids = lm.encodeFrom("", true, true)
	learn = make([]bool, len(ids))
	var pending string // instructions for a format without a system turn
	for _, m := range msgs {
		c := m.Content
		switch {
		case m.Role == RoleSystem && !f.system:
			pending = c
			continue
		case m.Role == RoleUser && pending != "":
			c, pending = pending+"\n\n"+c, ""
		}
		turn := f.turn(m.Role, c)
		if answer, ok := strings.CutPrefix(turn, f.reply); ok && m.Role == RoleAssistant {
			add(f.reply, false)
			add(answer, true)
			continue
		}
		add(turn, false)
	}
	return ids, learn
}

// CompletionTokens returns the tokens of a prompt followed by its
// completion and the end-of-text token, and which of them are the
// completion's, the tokens a fine-tune learns to write. Without a
// completion, every token of the prompt is learned: it is a passage of
// text to write like.
func (lm *LanguageModel) CompletionTokens(prompt, completion string) (ids []int32, learn []bool) {
	ids = lm.encode(prompt, false)
	learn = make([]bool, len(ids))
	if completion == "" {
		for i := range learn {
			learn[i] = true
		}
	} else {
		c := lm.encodeFrom(completion, false, false)
		ids = append(ids, c...)
		for range c {
			learn = append(learn, true)
		}
	}
	if eos := lm.tok.EOS(); eos >= 0 && int(eos) < lm.tok.VocabSize() {
		ids, learn = append(ids, eos), append(learn, true)
	}
	return ids, learn
}

// PlainChat writes a whole chat, every turn, in the plain format a
// language model with no chat format of its own is written to, as a model
// taught from scratch learns chats.
func PlainChat(msgs []Message) string {
	var b strings.Builder
	for _, m := range msgs {
		b.WriteString(plainChat.turn(m.Role, m.Content))
	}
	return b.String()
}
