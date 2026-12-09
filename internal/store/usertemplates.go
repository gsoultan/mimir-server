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

package store

import (
	"context"
	"errors"
	"fmt"
	"time"

	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/usertemplate"
)

// UserTemplate is a starting point people in a team made themselves.
// Body is the template as JSON (package templates reads it); it holds no
// rows of anyone's data.
type UserTemplate struct {
	ID      string
	TeamID  string
	Name    string
	Body    []byte
	Private bool
	// CreatedBy is the id of the user who made it.
	CreatedBy string
	Created   time.Time
	Updated   time.Time
}

// ErrTemplateTaken: the team has a template by that name.
var ErrTemplateTaken = errors.New("store: template name in use")

func fromUserTemplate(r usertemplate.Row) UserTemplate {
	return UserTemplate{
		ID: r.ID, TeamID: r.TeamID.V, Name: r.Name, Body: r.Body, Private: r.Private,
		CreatedBy: r.CreatedBy, Created: r.CreateTime.UTC(), Updated: r.UpdateTime.UTC(),
	}
}

// CreateUserTemplate saves a template, filling in ID, Created and
// Updated.
func (s *Store) CreateUserTemplate(ctx context.Context, t UserTemplate) (UserTemplate, error) {
	id, err := newID()
	if err != nil {
		return UserTemplate{}, err
	}
	t.ID, t.Created = id, now()
	t.Updated = t.Created
	if t.TeamID == "" {
		t.TeamID = DefaultTeam
	}
	n := usertemplate.Create()
	n.SetID(t.ID)
	n.SetCreateTime(t.Created)
	n.SetUpdateTime(t.Updated)
	n.SetName(t.Name)
	n.SetTeamID(t.TeamID)
	n.SetBody(runtime.JSON(t.Body))
	n.SetPrivate(t.Private)
	n.SetCreatedBy(t.CreatedBy)
	if _, err := n.Insert(ctx, s.ex); err != nil {
		if isUnique(err) {
			return UserTemplate{}, ErrTemplateTaken
		}
		return UserTemplate{}, fmt.Errorf("store: insert template: %w", err)
	}
	return t, nil
}

// GetUserTemplate returns one template.
func (s *Store) GetUserTemplate(ctx context.Context, id string) (UserTemplate, error) {
	r, ok, err := usertemplate.New().Where(usertemplate.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return UserTemplate{}, fmt.Errorf("store: get template: %w", err)
	}
	if !ok {
		return UserTemplate{}, ErrNotFound
	}
	return fromUserTemplate(r), nil
}

// ListUserTemplates returns the templates userID sees in a team: the
// team's shared ones and their own private ones, by name.
func (s *Store) ListUserTemplates(ctx context.Context, teamID, userID string) ([]UserTemplate, error) {
	rows, err := usertemplate.New().
		Where(usertemplate.TeamID.Eq(teamID)).
		Any(usertemplate.Private.Eq(false), usertemplate.CreatedBy.Eq(userID)).
		Order(usertemplate.Name.Asc()).
		Limit(1000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list templates: %w", err)
	}
	out := make([]UserTemplate, 0, len(rows))
	for _, r := range rows {
		out = append(out, fromUserTemplate(r))
	}
	return out, nil
}

// UpdateUserTemplate saves a template's name, body and who sees it.
func (s *Store) UpdateUserTemplate(ctx context.Context, t UserTemplate) (UserTemplate, error) {
	m := usertemplate.MutateKey(t.ID)
	m.SetName(t.Name)
	m.SetBody(runtime.JSON(t.Body))
	m.SetPrivate(t.Private)
	m.SetUpdateTime(now())
	if err := m.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return UserTemplate{}, ErrNotFound
		}
		if isUnique(err) {
			return UserTemplate{}, ErrTemplateTaken
		}
		return UserTemplate{}, fmt.Errorf("store: update template: %w", err)
	}
	return s.GetUserTemplate(ctx, t.ID)
}

// DeleteUserTemplate removes a template. Models built from it keep
// working: they never read it again.
func (s *Store) DeleteUserTemplate(ctx context.Context, id string) error {
	if err := usertemplate.Delete(ctx, s.ex, id); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return ErrNotFound
		}
		return fmt.Errorf("store: delete template: %w", err)
	}
	return nil
}
