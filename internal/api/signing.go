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

package api

import (
	"crypto/ed25519"
	"fmt"

	mim "github.com/gsoultan/mimir-model"

	"github.com/gsoultan/mimir-server/internal/convert"
	"github.com/gsoultan/mimir-server/internal/mapfile"
)

// ModelSigning says which uploaded model files the server takes, by their
// signatures (mimir-model's spec/signing.md).
type ModelSigning struct {
	// Keys are the public keys whose signatures the server trusts. A
	// signed .mim file signed by any other key is refused when Keys is not
	// empty.
	Keys []ed25519.PublicKey
	// Required refuses every model file that isn't a .mim file signed by
	// one of Keys, so a model can only come from someone holding one of
	// their private keys. It needs Keys.
	Required bool
}

// Validate reports a setting the server can't start with.
func (m ModelSigning) Validate() error {
	if m.Required && len(m.Keys) == 0 {
		return fmt.Errorf("requiring signed models needs at least one trusted model key")
	}
	return nil
}

// checkSignature applies the server's signing rules to b, an uploaded model
// file in format from (after conversion, b is a .mim file when from is
// convert.Mim). It returns a note on who signed it for the audit log, ""
// for an unsigned file, or an invalid-argument error that says why the file
// is refused. A signed file whose signature doesn't match is always
// refused: it was changed after it was signed.
func (s *Service) checkSignature(b []byte, from convert.Format) (string, error) {
	rules := s.ModelSigning
	if from != convert.Mim {
		if rules.Required {
			return "", invalid("This server takes only signed .mim files, and a %s can't carry a signature. Convert it to a .mim file, sign it with mim-sign, and upload that.", fileName(from))
		}
		return "", nil
	}
	f, err := mim.Parse(b)
	if err != nil {
		// The loader says what's wrong with it.
		return "", nil
	}
	if _, signed := f.Section(mim.SectionSignature); !signed {
		if rules.Required {
			return "", invalid("This server takes only signed models, and this .mim file isn't signed. Sign it with mim-sign using a key this server trusts, then upload it again.")
		}
		return "", nil
	}
	sig, err := f.VerifySignature(rules.Keys...)
	switch mim.CodeOf(err) {
	case "":
	case mim.CodeUntrustedSignature:
		return "", invalid("This .mim file is signed by key %s, which this server doesn't trust. An admin can add that key to the server's trusted model keys.", sig.KeyID())
	case mim.CodeHashMismatch:
		return "", invalid("This .mim file is damaged: part of it doesn't match the checksum written with it. Upload it again.")
	default:
		return "", invalid("This .mim file was changed after it was signed, so it can't be trusted. Get the file again from whoever signed it.")
	}
	note := "signed with key " + sig.KeyID()
	if sig.Signer != "" {
		note += " by " + fmt.Sprintf("%q", sig.Signer)
	}
	return note, nil
}

// checkWeightsSignature applies the signing rules to the weights of a model
// type the server builds (weights, or the file at path when weights is
// empty) and returns ", signed with key …" for the audit log when they are
// signed.
func (s *Service) checkWeightsSignature(weights []byte, path string) (string, error) {
	if !s.ModelSigning.Required && len(s.ModelSigning.Keys) == 0 {
		return "", nil
	}
	if path != "" {
		mf, err := mapfile.Open(path)
		if err != nil {
			return "", err
		}
		defer mf.Close()
		weights = mf.Bytes()
	}
	from := convert.Detect(weights)
	if from == "" {
		from = "weights"
	}
	note, err := s.checkSignature(weights, from)
	if note != "" {
		note = ", " + note
	}
	return note, err
}
