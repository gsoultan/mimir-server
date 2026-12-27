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

package auth

import (
	"context"
	"errors"
	"net/http"
	"strings"
	"time"

	"connectrpc.com/connect"

	"github.com/gsoultan/mimir-server/internal/store"
)

// SessionCookie carries the browser's session token. Over HTTPS the
// cookie gets the __Host- prefix, which browsers only accept from a secure
// origin for the whole site, so a subdomain or a plain-HTTP page can't
// plant one.
const (
	SessionCookie       = "mimir_session"
	SecureSessionCookie = "__Host-mimir_session"
)

// SessionTTL is how long a sign-in lasts at most; idle sessions end
// sooner (store.SessionIdleTTL). PendingTTL is how long a person has to
// enter their second factor.
const (
	SessionTTL = 30 * 24 * time.Hour
	PendingTTL = 10 * time.Minute
)

// PendingAllowed lists what a sign-in that still needs its code may call.
var PendingAllowed = map[string]bool{
	"/mimir.v1.AuthService/VerifySecondFactor": true,
	"/mimir.v1.AuthService/SignOut":            true,
}

// EnrollAllowed lists what a person who must still set up two-step
// verification may call: enough to set it up, and to leave.
var EnrollAllowed = map[string]bool{
	"/mimir.v1.AuthService/WhoAmI":          true,
	"/mimir.v1.AuthService/StartTwoFactor":  true,
	"/mimir.v1.AuthService/EnableTwoFactor": true,
	"/mimir.v1.AuthService/SignOut":         true,
}

// Public lists procedures anyone may call without signing in.
var Public = map[string]bool{
	"/mimir.v1.AuthService/GetSetupState": true,
	// CheckDatabase only answers before the server has a database.
	"/mimir.v1.AuthService/CheckDatabase": true,
	"/mimir.v1.AuthService/Setup":         true,
	"/mimir.v1.AuthService/SignIn":        true,
	"/mimir.v1.AuthService/SignOut":       true,
	// The sign-in page's buttons.
	"/mimir.v1.SignInService/ListSignInOptions": true,
}

// Required maps each procedure to the permission it needs. Model-level
// checks happen in the handlers, which know which model a call touches.
var Required = map[string]Permission{
	"/mimir.v1.ModelService/ListArchitectures":          ModelsRead,
	"/mimir.v1.ModelService/SaveArchitecture":           ModelsWrite,
	"/mimir.v1.ModelService/DeleteArchitecture":         ModelsWrite,
	"/mimir.v1.ModelService/GetDeviceModel":             ModelsPredict,
	"/mimir.v1.ModelService/ListModels":                 ModelsRead,
	"/mimir.v1.ModelService/GetModel":                   ModelsRead,
	"/mimir.v1.ModelService/CreateModel":                ModelsWrite,
	"/mimir.v1.ModelService/UpdateModel":                ModelsWrite,
	"/mimir.v1.ModelService/DeleteModel":                ModelsWrite,
	"/mimir.v1.ModelService/ListModelVersions":          ModelsRead,
	"/mimir.v1.ModelService/UseModelVersion":            ModelsWrite,
	"/mimir.v1.ModelService/DeleteModelVersion":         ModelsWrite,
	"/mimir.v1.ModelService/GetModelQuality":            ModelsRead,
	"/mimir.v1.ModelService/GetModelExample":            ModelsWrite,
	"/mimir.v1.ModelService/StartModelTrial":            ModelsWrite,
	"/mimir.v1.ModelService/StopModelTrial":             ModelsWrite,
	"/mimir.v1.ModelService/GetModelTrial":              ModelsRead,
	"/mimir.v1.ModelService/SetNewVersionShare":         ModelsWrite,
	"/mimir.v1.ModelService/SetModelCutoff":             ModelsWrite,
	"/mimir.v1.ModelService/ListKnownAnswers":           ModelsRead,
	"/mimir.v1.ModelService/SaveKnownAnswer":            ModelsWrite,
	"/mimir.v1.ModelService/DeleteKnownAnswer":          ModelsWrite,
	"/mimir.v1.ModelService/ListTestQuestions":          ModelsRead,
	"/mimir.v1.ModelService/SaveTestQuestion":           ModelsWrite,
	"/mimir.v1.ModelService/DeleteTestQuestion":         ModelsWrite,
	"/mimir.v1.ModelService/RunTestQuestions":           ModelsWrite,
	"/mimir.v1.ModelService/CheckGroups":                ModelsPredict,
	"/mimir.v1.ModelService/SetReviewBelow":             ModelsWrite,
	"/mimir.v1.ModelService/SetRetrainOnAlert":          ModelsWrite,
	"/mimir.v1.ModelService/ListReviews":                ModelsPredict,
	"/mimir.v1.ModelService/TeachAgain":                 ModelsWrite,
	"/mimir.v1.PredictService/SendFeedback":             ModelsPredict,
	"/mimir.v1.PredictService/Predict":                  ModelsPredict,
	"/mimir.v1.VisitService/PlanVisits":                 ModelsPredict,
	"/mimir.v1.VisitService/SimulateVisitPlan":          ModelsWrite,
	"/mimir.v1.VisitService/CreateVisitPlan":            ModelsWrite,
	"/mimir.v1.VisitService/ListVisitPlans":             ModelsRead,
	"/mimir.v1.VisitService/GetVisitPlan":               ModelsRead,
	"/mimir.v1.VisitService/ListPlanSalespeople":        ModelsRead,
	"/mimir.v1.VisitService/GetSalespersonPlan":         ModelsRead,
	"/mimir.v1.VisitService/RunVisitPlan":               ModelsWrite,
	"/mimir.v1.VisitService/CancelVisitPlan":            ModelsWrite,
	"/mimir.v1.VisitService/SetVisitPlanRepeat":         ModelsWrite,
	"/mimir.v1.VisitService/GetVisitPlanExample":        ModelsRead,
	"/mimir.v1.VisitService/DeleteVisitPlan":            ModelsWrite,
	"/mimir.v1.VisitService/CreateVisitForecast":        ModelsWrite,
	"/mimir.v1.VisitService/ListVisitForecasts":         ModelsRead,
	"/mimir.v1.VisitService/GetVisitForecast":           ModelsRead,
	"/mimir.v1.VisitService/TeachVisitForecast":         ModelsWrite,
	"/mimir.v1.VisitService/SetVisitForecastRepeat":     ModelsWrite,
	"/mimir.v1.VisitService/SetVisitForecastHistory":    ModelsWrite,
	"/mimir.v1.VisitService/RenewVisitForecast":         ModelsWrite,
	"/mimir.v1.VisitService/SetVisitForecastQuery":      DatabaseQuery,
	"/mimir.v1.VisitService/GetVisitForecastProof":      ModelsRead,
	"/mimir.v1.VisitService/GetForecastCustomer":        ModelsRead,
	"/mimir.v1.VisitService/GetVisitPlanResults":        ModelsRead,
	"/mimir.v1.VisitService/DeleteVisitForecast":        ModelsWrite,
	"/mimir.v1.VisitService/GetVisitForecastExample":    ModelsRead,
	"/mimir.v1.VisitService/GetHistoryExample":          ModelsRead,
	"/mimir.v1.VisitService/PeekHistory":                ModelsWrite,
	"/mimir.v1.VisitService/CheckHistory":               ModelsWrite,
	"/mimir.v1.PredictService/Generate":                 ModelsPredict,
	"/mimir.v1.PredictService/GenerateStream":           ModelsPredict,
	"/mimir.v1.PredictService/Chat":                     ModelsPredict,
	"/mimir.v1.PredictService/Explain":                  ModelsPredict,
	"/mimir.v1.PredictService/ExplainModel":             ModelsPredict,
	"/mimir.v1.PredictService/FindFlips":                ModelsPredict,
	"/mimir.v1.MediaService/Transcribe":                 ModelsPredict,
	"/mimir.v1.MediaService/MatchPhotos":                ModelsPredict,
	"/mimir.v1.DatasetService/ListDatasets":             ModelsWrite,
	"/mimir.v1.DatasetService/GetDataset":               ModelsWrite,
	"/mimir.v1.DatasetService/ProfileDataset":           ModelsWrite,
	"/mimir.v1.DatasetService/ProfileData":              ModelsWrite,
	"/mimir.v1.DatasetService/ListModelData":            ModelsWrite,
	"/mimir.v1.DatasetService/CreateDataset":            ModelsWrite,
	"/mimir.v1.DatasetService/DeleteDataset":            ModelsWrite,
	"/mimir.v1.DatasetService/DeleteDatasets":           ModelsWrite,
	"/mimir.v1.DatasetService/ListDatasetRows":          ModelsWrite,
	"/mimir.v1.DatasetService/CheckDataset":             ModelsWrite,
	"/mimir.v1.DatasetService/MakeRows":                 ModelsWrite,
	"/mimir.v1.DatasetService/RenewExamples":            ModelsWrite,
	"/mimir.v1.DatasetService/TeachCheckedAnswers":      ModelsWrite,
	"/mimir.v1.DatasetService/ListExampleFiles":         ModelsRead,
	"/mimir.v1.DatasetService/SetRenewal":               ModelsWrite,
	"/mimir.v1.TemplateService/ListTemplates":           ModelsRead,
	"/mimir.v1.TemplateService/GetTemplateExample":      ModelsRead,
	"/mimir.v1.TemplateService/CreateTemplate":          ModelsWrite,
	"/mimir.v1.TemplateService/UpdateTemplate":          ModelsWrite,
	"/mimir.v1.TemplateService/DeleteTemplate":          ModelsWrite,
	"/mimir.v1.TemplateService/DraftTemplate":           ModelsRead,
	"/mimir.v1.TrainingService/ListJobs":                ModelsWrite,
	"/mimir.v1.TrainingService/GetJob":                  ModelsWrite,
	"/mimir.v1.TrainingService/CreateJob":               ModelsWrite,
	"/mimir.v1.TrainingService/EstimateJob":             ModelsWrite,
	"/mimir.v1.TrainingService/AdviseKind":              ModelsWrite,
	"/mimir.v1.TrainingService/QuickTest":               ModelsWrite,
	"/mimir.v1.TrainingService/CancelJob":               ModelsWrite,
	"/mimir.v1.TrainingService/ResumeJob":               ModelsWrite,
	"/mimir.v1.TrainingService/DeleteJob":               ModelsWrite,
	"/mimir.v1.AuthService/WhoAmI":                      "",
	"/mimir.v1.AuthService/ChangePassword":              "",
	"/mimir.v1.AuthService/VerifySecondFactor":          "",
	"/mimir.v1.AuthService/StartTwoFactor":              "",
	"/mimir.v1.AuthService/EnableTwoFactor":             "",
	"/mimir.v1.AuthService/DisableTwoFactor":            "",
	"/mimir.v1.AuthService/ListSessions":                "",
	"/mimir.v1.AuthService/RevokeSessions":              "",
	"/mimir.v1.UserService/ListUsers":                   UsersRead,
	"/mimir.v1.UserService/CreateUser":                  UsersWrite,
	"/mimir.v1.UserService/UpdateUser":                  UsersWrite,
	"/mimir.v1.UserService/DeleteUser":                  UsersWrite,
	"/mimir.v1.ApiKeyService/ListApiKeys":               KeysManage,
	"/mimir.v1.ApiKeyService/CreateApiKey":              KeysManage,
	"/mimir.v1.ApiKeyService/RevokeApiKey":              KeysManage,
	"/mimir.v1.AuditService/ListAuditEvents":            AuditRead,
	"/mimir.v1.WebhookService/ListWebhooks":             WebhooksManage,
	"/mimir.v1.WebhookService/CreateWebhook":            WebhooksManage,
	"/mimir.v1.WebhookService/UpdateWebhook":            WebhooksManage,
	"/mimir.v1.WebhookService/DeleteWebhook":            WebhooksManage,
	"/mimir.v1.WebhookService/SendTestEvent":            WebhooksManage,
	"/mimir.v1.WebhookService/ListDeliveries":           WebhooksManage,
	"/mimir.v1.WebhookService/Redeliver":                WebhooksManage,
	"/mimir.v1.SettingsService/GetSettings":             SettingsManage,
	"/mimir.v1.SettingsService/UpdateAlerts":            SettingsManage,
	"/mimir.v1.SettingsService/SendTestAlert":           SettingsManage,
	"/mimir.v1.SettingsService/UpdateRetention":         SettingsManage,
	"/mimir.v1.SettingsService/UpdateSecurity":          SettingsManage,
	"/mimir.v1.SettingsService/GetDatabaseInfo":         SettingsManage,
	"/mimir.v1.SettingsService/UpdateLimits":            SettingsManage,
	"/mimir.v1.SettingsService/UpdateTraining":          SettingsManage,
	"/mimir.v1.SettingsService/GetUpdates":              SettingsManage,
	"/mimir.v1.SettingsService/CheckForUpdates":         SettingsManage,
	"/mimir.v1.SettingsService/InstallUpdate":           SettingsManage,
	"/mimir.v1.SettingsService/UpdateAutoUpdates":       SettingsManage,
	"/mimir.v1.SettingsService/GetUsage":                ModelsRead,
	"/mimir.v1.SettingsService/GetAbout":                "",
	"/mimir.v1.SettingsService/GetCompanyDaysOff":       ModelsRead,
	"/mimir.v1.SettingsService/UpdateCompanyDaysOff":    SettingsManage,
	"/mimir.v1.DatasetService/TestQuery":                DatabaseQuery,
	"/mimir.v1.DatasetService/TestBucket":               DatabaseQuery,
	"/mimir.v1.ConnectionService/ListConnections":       DatabaseQuery,
	"/mimir.v1.ConnectionService/GetConnection":         DatabaseQuery,
	"/mimir.v1.ConnectionService/CreateConnection":      DatabaseQuery,
	"/mimir.v1.ConnectionService/UpdateConnection":      DatabaseQuery,
	"/mimir.v1.ConnectionService/DeleteConnection":      DatabaseQuery,
	"/mimir.v1.ConnectionService/TestConnection":        DatabaseQuery,
	"/mimir.v1.ConnectionService/ParseConnectionString": DatabaseQuery,
	"/mimir.v1.ConnectionService/ListTables":            DatabaseQuery,
	"/mimir.v1.ConnectionService/BuildQuery":            DatabaseQuery,
	"/mimir.v1.ConnectionService/CheckQuery":            DatabaseQuery,
	"/mimir.v1.ConnectionService/PreviewQuery":          DatabaseQuery,
	"/mimir.v1.DatasetService/RefreshDataset":           ModelsWrite,
	"/mimir.v1.DatasetService/FixDataset":               ModelsWrite,
	"/mimir.v1.TrainingService/SetRepeat":               ModelsWrite,
	"/mimir.v1.TrainingService/CompareJobs":             ModelsWrite,
	"/mimir.v1.TrainingService/StartStudy":              ModelsWrite,
	"/mimir.v1.TrainingService/GetStudy":                ModelsWrite,
	"/mimir.v1.BenchmarkService/ListBenchmarks":         ModelsWrite,
	"/mimir.v1.BenchmarkService/GetBenchmark":           ModelsWrite,
	"/mimir.v1.BenchmarkService/CreateBenchmark":        ModelsWrite,
	"/mimir.v1.BenchmarkService/DeleteBenchmark":        ModelsWrite,
	"/mimir.v1.BenchmarkService/ScoreModels":            ModelsWrite,
	"/mimir.v1.ScoringService/ListScorings":             ModelsWrite,
	"/mimir.v1.ScoringService/GetScoring":               ModelsWrite,
	"/mimir.v1.ScoringService/CreateScoring":            ModelsWrite,
	"/mimir.v1.ScoringService/RunScoring":               ModelsWrite,
	"/mimir.v1.ScoringService/CancelScoring":            ModelsWrite,
	"/mimir.v1.ScoringService/SetScoringRepeat":         ModelsWrite,
	"/mimir.v1.ScoringService/DeleteScoring":            ModelsWrite,
	"/mimir.v1.DocumentService/ListCollections":         ModelsRead,
	"/mimir.v1.SolutionService/ListSolutions":           ModelsRead,
	"/mimir.v1.SolutionService/GetSolution":             ModelsRead,
	"/mimir.v1.SolutionService/CheckSolution":           ModelsWrite,
	"/mimir.v1.SolutionService/TrySolution":             ModelsWrite,
	"/mimir.v1.SolutionService/CreateSolution":          ModelsWrite,
	"/mimir.v1.SolutionService/UpdateSolution":          ModelsWrite,
	"/mimir.v1.SolutionService/RunSolution":             ModelsWrite,
	"/mimir.v1.SolutionService/CancelSolution":          ModelsWrite,
	"/mimir.v1.SolutionService/DeleteSolution":          ModelsWrite,
	"/mimir.v1.SolutionService/AnswerSolution":          ModelsPredict,
	"/mimir.v1.SolutionService/ListSolutionRuns":        ModelsRead,
	"/mimir.v1.SolutionService/StartSolutionRun":        ModelsPredict,
	"/mimir.v1.SolutionService/GetSolutionRun":          ModelsPredict,
	"/mimir.v1.SolutionService/LookupSolution":          ModelsPredict,
	"/mimir.v1.SolutionService/ListSolutionPins":        ModelsRead,
	"/mimir.v1.SolutionService/PinSolution":             ModelsRead,
	"/mimir.v1.SolutionService/UnpinSolution":           ModelsRead,
	"/mimir.v1.DocumentService/GetCollection":           ModelsRead,
	"/mimir.v1.DocumentService/CreateCollection":        ModelsWrite,
	"/mimir.v1.DocumentService/UpdateCollection":        ModelsWrite,
	"/mimir.v1.DocumentService/DeleteCollection":        ModelsWrite,
	"/mimir.v1.DocumentService/AddDocument":             ModelsWrite,
	"/mimir.v1.DocumentService/GetDocument":             ModelsRead,
	"/mimir.v1.DocumentService/GetDocumentFile":         ModelsRead,
	"/mimir.v1.DocumentService/GetThumbnails":           ModelsRead,
	"/mimir.v1.DocumentService/DeleteDocument":          ModelsWrite,
	"/mimir.v1.DocumentService/Search":                  ModelsPredict,
	"/mimir.v1.DocumentService/Ask":                     ModelsPredict,
	"/mimir.v1.DocumentService/SortPhotos":              ModelsPredict,
	"/mimir.v1.WorkerService/ListWorkers":               WorkersManage,
	"/mimir.v1.WorkerService/GetWorker":                 WorkersManage,
	"/mimir.v1.WorkerService/ReplaceWorkerToken":        WorkersManage,
	"/mimir.v1.WorkerService/SetWorkerTasks":            WorkersManage,
	"/mimir.v1.WorkerService/SetWorkerReadData":         WorkersManage,
	"/mimir.v1.WorkerService/ListWorkerChoices":         ModelsWrite,
	"/mimir.v1.ModelService/SetModelWorker":             ModelsWrite,
	"/mimir.v1.WorkerService/CreateWorker":              WorkersManage,
	"/mimir.v1.WorkerService/DeleteWorker":              WorkersManage,
	"/mimir.v1.WorkerService/GetCloudGpu":               WorkersManage,
	"/mimir.v1.WorkerService/UpdateCloudGpu":            WorkersManage,
	"/mimir.v1.WorkerService/StopCloudGpu":              WorkersManage,
	"/mimir.v1.TeamService/ListTeams":                   TeamsManage,
	"/mimir.v1.TeamService/CreateTeam":                  TeamsManage,
	"/mimir.v1.TeamService/UpdateTeam":                  TeamsManage,
	"/mimir.v1.TeamService/DeleteTeam":                  TeamsManage,
	"/mimir.v1.SignInService/ListSignInProviders":       SettingsManage,
	"/mimir.v1.SignInService/SaveSignInProvider":        SettingsManage,
	"/mimir.v1.SignInService/DeleteSignInProvider":      SettingsManage,
}

// ErrSignedOut is returned to callers with no valid credentials.
var ErrSignedOut = connect.NewError(connect.CodeUnauthenticated, errors.New("Sign in to continue."))

// ErrForbidden is returned to callers who lack a permission.
var ErrForbidden = connect.NewError(connect.CodePermissionDenied, errors.New("You don't have permission to do that."))

// ErrMustEnroll is returned when an admin requires two-step verification
// and the caller hasn't set it up yet.
var ErrMustEnroll = connect.NewError(connect.CodeFailedPrecondition, errors.New("Set up two-step verification to continue."))

// MustEnroll decides whether a signed-in person has to set up two-step
// verification before doing anything else.
type MustEnroll func(ctx context.Context, u store.User) (bool, error)

// SelfAuthenticated lists the streams that check their caller themselves:
// a worker's link proves itself with its token inside the stream.
var SelfAuthenticated = map[string]bool{
	"/mimir.v1.WorkerService/Link": true,
}

// Interceptor authenticates every request from its cookie or bearer key
// and checks the procedure's permission, for calls and streams alike. It
// never reaches the handler for a procedure it doesn't know.
func Interceptor(st *store.Store, mustEnroll MustEnroll) connect.Interceptor {
	return guard{st, mustEnroll}
}

type guard struct {
	st         *store.Store
	mustEnroll MustEnroll
}

func (g guard) WrapUnary(next connect.UnaryFunc) connect.UnaryFunc {
	return func(ctx context.Context, req connect.AnyRequest) (connect.AnyResponse, error) {
		if req.Spec().IsClient {
			return next(ctx, req)
		}
		ctx, err := g.check(ctx, req.Spec().Procedure, req.Header(), req.Peer().Addr)
		if err != nil {
			return nil, err
		}
		return next(ctx, req)
	}
}

func (g guard) WrapStreamingClient(next connect.StreamingClientFunc) connect.StreamingClientFunc {
	return next
}

func (g guard) WrapStreamingHandler(next connect.StreamingHandlerFunc) connect.StreamingHandlerFunc {
	return func(ctx context.Context, conn connect.StreamingHandlerConn) error {
		proc := conn.Spec().Procedure
		if SelfAuthenticated[proc] {
			return next(ctx, conn)
		}
		ctx, err := g.check(ctx, proc, conn.RequestHeader(), conn.Peer().Addr)
		if err != nil {
			return err
		}
		return next(ctx, conn)
	}
}

// Check signs in the caller of a plain HTTP request, such as an upload,
// and checks they may call proc, as the interceptor does for RPCs. It
// returns ctx carrying them.
func Check(ctx context.Context, st *store.Store, mustEnroll MustEnroll, proc string, h http.Header, addr string) (context.Context, error) {
	return guard{st, mustEnroll}.check(ctx, proc, h, addr)
}

// check signs the caller in and checks they may call proc, returning ctx
// carrying them.
func (g guard) check(ctx context.Context, proc string, h http.Header, addr string) (context.Context, error) {
	p, err := Authenticate(ctx, g.st, h, addr)
	if err != nil {
		return ctx, err
	}
	if p != nil && p.Session != nil && p.Session.Pending && !PendingAllowed[proc] {
		p = nil // half signed in: only the second factor counts
	}
	if p != nil {
		ctx = WithPrincipal(ctx, *p)
	}
	if Public[proc] {
		return ctx, nil
	}
	perm, known := Required[proc]
	if !known {
		return ctx, ErrForbidden
	}
	if p == nil {
		return ctx, ErrSignedOut
	}
	if perm != "" && !p.Can(perm) {
		return ctx, ErrForbidden
	}
	if p.Session != nil && !p.User.TwoFactor() && !EnrollAllowed[proc] && g.mustEnroll != nil {
		must, err := g.mustEnroll(ctx, p.User)
		if err != nil {
			return ctx, connect.NewError(connect.CodeInternal, err)
		}
		if must {
			return ctx, ErrMustEnroll
		}
	}
	return ctx, nil
}

// Authenticate returns the caller, nil when anonymous, or an error when
// credentials were offered but are wrong. A session only counts from the
// browser that started it: a token replayed elsewhere ends the session.
func Authenticate(ctx context.Context, st *store.Store, h http.Header, remoteAddr string) (*Principal, error) {
	if a := h.Get("Authorization"); a != "" {
		secret, ok := strings.CutPrefix(a, "Bearer ")
		if !ok || !strings.HasPrefix(secret, KeyPrefix) {
			return nil, connect.NewError(connect.CodeUnauthenticated, errors.New("Use an API key: Authorization: Bearer mimir_..."))
		}
		key, user, err := st.KeyUser(ctx, HashToken(secret))
		if errors.Is(err, store.ErrNotFound) {
			return nil, connect.NewError(connect.CodeUnauthenticated, errors.New("That API key isn't valid. It may have been revoked."))
		}
		if err != nil {
			return nil, connect.NewError(connect.CodeInternal, err)
		}
		if user.Disabled {
			return nil, connect.NewError(connect.CodeUnauthenticated, errors.New("This account is disabled."))
		}
		return &Principal{User: user, Key: &key, Access: Effective(user.Access, key.Access)}, nil
	}
	token := SessionTokenFor(h, HTTPSFrom(ctx))
	if token == "" {
		return nil, nil
	}
	se, user, err := st.LookupSession(ctx, HashToken(token), Device(h.Get("User-Agent")))
	switch {
	case errors.Is(err, store.ErrNotFound):
		return nil, nil // stale cookie: treat as signed out
	case errors.Is(err, store.ErrWrongDevice):
		st.DeleteSession(ctx, HashToken(token))
		return nil, nil
	case err != nil:
		return nil, connect.NewError(connect.CodeInternal, err)
	}
	if user.Disabled {
		return nil, nil
	}
	return &Principal{User: user, Access: user.Access, Session: &se}, nil
}

// SessionToken reads the session cookie, whichever name it has. It is
// for ending a session the browser still names, such as on sign-out;
// to sign a caller in, use SessionTokenFor.
func SessionToken(h http.Header) string {
	if t := cookie(h, SecureSessionCookie); t != "" {
		return t
	}
	return cookie(h, SessionCookie)
}

// SessionTokenFor reads the session cookie that counts for a request
// that came over HTTPS or not. Over HTTPS only the __Host- cookie
// counts: the plain one could have been planted by a subdomain or over
// plain HTTP, and would sign the browser in to an account of the
// planter's choosing. Over plain HTTP a browser never sends the secure
// one, so the plain cookie is the only one there is.
func SessionTokenFor(h http.Header, https bool) string {
	if https {
		return cookie(h, SecureSessionCookie)
	}
	return cookie(h, SessionCookie)
}

type httpsKey struct{}

// WithHTTPS notes on ctx whether the request reached the server over
// HTTPS: TLS served here, or a trusted proxy's word. Authenticate reads
// it to pick the cookie that counts.
func WithHTTPS(ctx context.Context, https bool) context.Context {
	return context.WithValue(ctx, httpsKey{}, https)
}

// HTTPSFrom reports what WithHTTPS noted; false when nothing was.
func HTTPSFrom(ctx context.Context) bool {
	https, _ := ctx.Value(httpsKey{}).(bool)
	return https
}

func cookie(h http.Header, name string) string {
	for _, c := range h.Values("Cookie") {
		for part := range strings.SplitSeq(c, ";") {
			k, v, _ := strings.Cut(strings.TrimSpace(part), "=")
			if k == name {
				return v
			}
		}
	}
	return ""
}

// SetSessionCookie writes a sign-in cookie on the response.
func SetSessionCookie(h http.Header, token string, secure bool, ttl time.Duration) {
	c := &http.Cookie{
		Name: SessionCookie, Value: token, Path: "/", HttpOnly: true, Secure: secure,
		SameSite: http.SameSiteLaxMode, MaxAge: int(ttl / time.Second),
	}
	if secure {
		c.Name = SecureSessionCookie
	}
	h.Add("Set-Cookie", c.String())
}

// ClearSessionCookie removes the sign-in cookie, whichever name it had.
func ClearSessionCookie(h http.Header) {
	for _, name := range []string{SessionCookie, SecureSessionCookie} {
		c := &http.Cookie{Name: name, Value: "", Path: "/", HttpOnly: true, Secure: name == SecureSessionCookie, SameSite: http.SameSiteLaxMode, MaxAge: -1}
		h.Add("Set-Cookie", c.String())
	}
}
