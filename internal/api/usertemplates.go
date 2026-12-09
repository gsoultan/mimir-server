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
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"unicode/utf8"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/templates"
)

// TeamCategory is the category of templates people in a team made.
const TeamCategory = "team"

// Limits on a template people write.
const (
	maxTemplateColumns = 100
	maxTemplateTips    = 10
	maxTemplateText    = 300 // characters of a question, meaning or source
	maxTemplateTip     = 500
	maxTemplateExample = 100
	maxTemplateRows    = 10_000_000
)

// template returns the template with id, nil for an empty id, or an
// error naming a template that doesn't exist or the caller can't see:
// a built-in one, or one their team made.
func (s *Service) template(ctx context.Context, id string) (*templates.Template, error) {
	if id == "" {
		return nil, nil
	}
	if t, ok := templates.Get(id); ok {
		return &t, nil
	}
	if store.ValidID(id) {
		if u, err := s.userTemplate(ctx, id); err == nil {
			t, err := u.template()
			if err != nil {
				return nil, s.internal(ctx, err)
			}
			return &t, nil
		}
	}
	return nil, invalid("There's no template called %q.", id)
}

// userTemplate returns a template the caller's team made that the caller
// sees; any other reads as missing.
func (s *Service) userTemplate(ctx context.Context, id string) (teamTemplate, error) {
	missing := connect.NewError(connect.CodeNotFound, errors.New("No such template."))
	if !store.ValidID(id) {
		return teamTemplate{}, missing
	}
	u, err := s.store.GetUserTemplate(ctx, id)
	if errors.Is(err, store.ErrNotFound) {
		return teamTemplate{}, missing
	}
	if err != nil {
		return teamTemplate{}, s.internal(ctx, err)
	}
	p, _ := auth.From(ctx)
	if u.TeamID != p.Team() || (u.Private && u.CreatedBy != p.User.ID) {
		return teamTemplate{}, missing
	}
	return teamTemplate{u}, nil
}

// teamTemplate is a stored template people made.
type teamTemplate struct{ store.UserTemplate }

func (u teamTemplate) template() (templates.Template, error) {
	var t templates.Template
	if err := json.Unmarshal(u.Body, &t); err != nil {
		return t, fmt.Errorf("api: template %s: %w", u.ID, err)
	}
	t.ID, t.Name, t.Category = u.ID, u.Name, TeamCategory
	return t, nil
}

// canEdit says whether the caller may change or delete u: its maker, or
// an admin of the team.
func canEdit(p auth.Principal, u store.UserTemplate) bool {
	return p.Can(auth.ModelsWrite) && (u.CreatedBy == p.User.ID || p.Can(auth.UsersWrite))
}

// teamTemplates returns the templates the caller's team made that the
// caller sees, as the list shows them.
func (s *Service) teamTemplates(ctx context.Context) ([]*mimirv1.Template, error) {
	p, _ := auth.From(ctx)
	us, err := s.store.ListUserTemplates(ctx, p.Team(), p.User.ID)
	if err != nil || len(us) == 0 {
		return nil, err
	}
	names := map[string]string{}
	if people, err := s.store.ListUsers(ctx, p.Team()); err == nil {
		for _, x := range people {
			names[x.ID] = x.Name
		}
	}
	out := make([]*mimirv1.Template, 0, len(us))
	for _, u := range us {
		t, err := teamTemplate{u}.template()
		if err != nil {
			s.log.Warn("skipping a template that doesn't read", "id", u.ID, "err", err)
			continue
		}
		out = append(out, teamTemplateProto(p, u, t, names[u.CreatedBy]))
	}
	return out, nil
}

func teamTemplateProto(p auth.Principal, u store.UserTemplate, t templates.Template, maker string) *mimirv1.Template {
	out := templateProto(t)
	out.Team, out.Private, out.Mine, out.CanEdit = true, u.Private, u.CreatedBy == p.User.ID, canEdit(p, u)
	out.MadeBy, out.CreateTime = maker, timestamppb.New(u.Created)
	return out
}

func (s *Service) CreateTemplate(ctx context.Context, req *connect.Request[mimirv1.CreateTemplateRequest]) (*connect.Response[mimirv1.CreateTemplateResponse], error) {
	p, _ := auth.From(ctx)
	t, private, err := templateFromInput(req.Msg.GetTemplate())
	if err != nil {
		return nil, err
	}
	body, err := json.Marshal(t)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	u, err := s.store.CreateUserTemplate(ctx, store.UserTemplate{TeamID: p.Team(), Name: t.Name, Body: body, Private: private, CreatedBy: p.User.ID})
	if errors.Is(err, store.ErrTemplateTaken) {
		return nil, connect.NewError(connect.CodeAlreadyExists, fmt.Errorf("Your team already has a template called %q. Pick another name.", t.Name))
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "template.create", u.Name, "")
	t.ID, t.Category = u.ID, TeamCategory
	return connect.NewResponse(&mimirv1.CreateTemplateResponse{Template: teamTemplateProto(p, u, t, p.User.Name)}), nil
}

func (s *Service) UpdateTemplate(ctx context.Context, req *connect.Request[mimirv1.UpdateTemplateRequest]) (*connect.Response[mimirv1.UpdateTemplateResponse], error) {
	p, _ := auth.From(ctx)
	cur, err := s.editableTemplate(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	t, private, err := templateFromInput(req.Msg.GetTemplate())
	if err != nil {
		return nil, err
	}
	body, err := json.Marshal(t)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	cur.Name, cur.Body, cur.Private = t.Name, body, private
	u, err := s.store.UpdateUserTemplate(ctx, cur)
	if errors.Is(err, store.ErrTemplateTaken) {
		return nil, connect.NewError(connect.CodeAlreadyExists, fmt.Errorf("Your team already has a template called %q. Pick another name.", t.Name))
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "template.update", u.Name, "")
	maker := ""
	if x, err := s.store.GetUser(ctx, u.CreatedBy); err == nil {
		maker = x.Name
	}
	t.ID, t.Category = u.ID, TeamCategory
	return connect.NewResponse(&mimirv1.UpdateTemplateResponse{Template: teamTemplateProto(p, u, t, maker)}), nil
}

func (s *Service) DeleteTemplate(ctx context.Context, req *connect.Request[mimirv1.DeleteTemplateRequest]) (*connect.Response[mimirv1.DeleteTemplateResponse], error) {
	p, _ := auth.From(ctx)
	u, err := s.editableTemplate(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if err := s.store.DeleteUserTemplate(ctx, u.ID); err != nil && !errors.Is(err, store.ErrNotFound) {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "template.delete", u.Name, "")
	return connect.NewResponse(&mimirv1.DeleteTemplateResponse{}), nil
}

// editableTemplate returns a template the caller may change.
func (s *Service) editableTemplate(ctx context.Context, id string) (store.UserTemplate, error) {
	if _, ok := templates.Get(id); ok {
		return store.UserTemplate{}, connect.NewError(connect.CodePermissionDenied, errors.New("Templates that come with mimir can't be changed. Make a copy instead."))
	}
	u, err := s.userTemplate(ctx, id)
	if err != nil {
		return store.UserTemplate{}, err
	}
	if p, _ := auth.From(ctx); !canEdit(p, u.UserTemplate) {
		return store.UserTemplate{}, connect.NewError(connect.CodePermissionDenied, errors.New("Only the person who made this template, or an admin, can change it."))
	}
	return u.UserTemplate, nil
}

func (s *Service) DraftTemplate(ctx context.Context, req *connect.Request[mimirv1.DraftTemplateRequest]) (*connect.Response[mimirv1.DraftTemplateResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	notTable := connect.NewError(connect.CodeFailedPrecondition, errors.New("Only a model taught from a table can be saved as a template for now."))
	if m.JobID == "" {
		return nil, notTable
	}
	j, err := s.store.GetJob(ctx, m.JobID)
	if err != nil {
		return nil, notTable
	}
	d, err := s.store.GetDataset(ctx, j.DatasetID)
	if err != nil || d.Kind != store.DatasetTable || d.Target == "" {
		return nil, notTable
	}
	in := &mimirv1.TemplateInput{Name: m.Name, RowsMin: niceRows(d.Rows)}
	cols := m.Columns
	if len(cols) == 0 {
		for _, f := range m.Features {
			cols = append(cols, schema.Column{Name: f, Kind: schema.Number})
		}
	}
	for _, c := range cols {
		if c.Kind == schema.Photo || c.Kind == schema.Key {
			return nil, notTable
		}
		tc := &mimirv1.TemplateColumn{Name: c.Name, Kind: string(c.Kind)}
		if c.Kind == schema.Category && len(c.Values) > 0 {
			tc.Examples = []string{c.Values[0]}
		}
		in.Columns = append(in.Columns, tc)
	}
	answer := &mimirv1.TemplateColumn{Name: d.Target}
	switch {
	case d.NumberTarget || len(m.Labels) == 0:
		in.Kind, answer.Kind = templates.Number, string(schema.Number)
	case len(m.Labels) == 2:
		in.Kind, answer.Kind = templates.YesNo, string(schema.YesNo)
	default:
		in.Kind, answer.Kind = templates.Group, string(schema.Category)
	}
	in.Columns = append(in.Columns, answer)
	return connect.NewResponse(&mimirv1.DraftTemplateResponse{Template: in}), nil
}

// niceRows rounds how many rows a model learned from down to a round
// number to ask for, at least 100.
func niceRows(n int64) int64 {
	for _, r := range []int64{100_000, 50_000, 20_000, 10_000, 5_000, 2_000, 1_000, 500, 200} {
		if n >= r {
			return r
		}
	}
	return 100
}

// templateFromInput checks what a person wrote and makes a template of
// it, and says whether it is private.
func templateFromInput(in *mimirv1.TemplateInput) (templates.Template, bool, error) {
	if in == nil {
		return templates.Template{}, false, invalid("Fill in the template.")
	}
	text := func(v, what string, need bool, max int) (string, error) {
		v = strings.TrimSpace(v)
		if need && v == "" {
			return "", invalid("Write %s.", what)
		}
		if utf8.RuneCountInString(v) > max {
			return "", invalid("Keep %s under %d characters.", what, max)
		}
		return v, nil
	}
	var t templates.Template
	var err error
	if t.Name, err = text(in.GetName(), "a name", true, 100); err != nil {
		return t, false, err
	}
	if t.Question, err = text(in.GetQuestion(), "what the template answers", true, maxTemplateText); err != nil {
		return t, false, err
	}
	if t.RowMeans, err = text(in.GetRowMeans(), "what one row is", false, maxTemplateText); err != nil {
		return t, false, err
	}
	if t.Source, err = text(in.GetSource(), "where the data comes from", false, maxTemplateText); err != nil {
		return t, false, err
	}
	t.SourceShort = t.Source
	t.Kind = in.GetKind()
	var answerKind schema.Kind
	switch t.Kind {
	case templates.YesNo:
		answerKind = schema.YesNo
	case templates.Group:
		answerKind = schema.Category
	case templates.Number:
		answerKind = schema.Number
	default:
		return t, false, invalid("Pick what the answer is: yes or no, a group, or a number.")
	}
	cols := in.GetColumns()
	if len(cols) < 2 {
		return t, false, invalid("Add at least two columns: one the model reads and the answer.")
	}
	if len(cols) > maxTemplateColumns {
		return t, false, invalid("At most %d columns fit in a template.", maxTemplateColumns)
	}
	seen := map[string]bool{}
	t.Data = templates.Table
	for i, c := range cols {
		last := i == len(cols)-1
		name := strings.TrimSpace(c.GetName())
		if name == "" {
			return t, false, invalid("Column %d needs a name.", i+1)
		}
		if utf8.RuneCountInString(name) > 100 {
			return t, false, invalid("Keep the name of column %d under 100 characters.", i+1)
		}
		k := templates.Key(name)
		if k == "" {
			return t, false, invalid("Column %q needs a letter or digit in its name.", name)
		}
		if seen[k] {
			return t, false, invalid("Two columns are called %q. Give each column its own name.", name)
		}
		seen[k] = true
		kind := schema.Kind(c.GetKind())
		if last {
			kind = answerKind
		} else if !slices.Contains([]schema.Kind{schema.Number, schema.Category, schema.YesNo, schema.Text}, kind) {
			return t, false, invalid("Pick the kind of value for column %q.", name)
		}
		if kind == schema.Text {
			t.Data = templates.Text
		}
		meaning, err := text(c.GetMeaning(), fmt.Sprintf("what %s means", name), false, maxTemplateText)
		if err != nil {
			return t, false, err
		}
		var ex []string
		for _, e := range c.GetExamples() {
			if e = strings.TrimSpace(e); e != "" && len(ex) < 5 {
				if utf8.RuneCountInString(e) > maxTemplateExample {
					return t, false, invalid("Keep the example for %q under %d characters.", name, maxTemplateExample)
				}
				ex = append(ex, e)
			}
		}
		t.Columns = append(t.Columns, templates.Column{Name: name, Kind: kind, Meaning: meaning, Examples: ex, Optional: c.GetOptional() && !last})
	}
	answer := t.Columns[len(t.Columns)-1]
	t.Predicts = answer.Meaning
	if t.Predicts == "" {
		t.Predicts = answer.Name
	}
	t.RowsMin = in.GetRowsMin()
	if t.RowsMin == 0 {
		t.RowsMin = 500
	}
	if t.RowsMin < 10 || t.RowsMin > maxTemplateRows {
		return t, false, invalid("Rows to start should be between 10 and %d.", maxTemplateRows)
	}
	t.RowsGood, t.RowsGreat = t.RowsMin*5, t.RowsMin*20
	for _, tip := range in.GetTips() {
		if tip = strings.TrimSpace(tip); tip == "" {
			continue
		}
		if utf8.RuneCountInString(tip) > maxTemplateTip {
			return t, false, invalid("Keep each tip under %d characters.", maxTemplateTip)
		}
		if len(t.Tips) == maxTemplateTips {
			return t, false, invalid("At most %d tips fit in a template.", maxTemplateTips)
		}
		t.Tips = append(t.Tips, tip)
	}
	return t, in.GetPrivate(), nil
}
