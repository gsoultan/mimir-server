import { createConnectQueryKey, createInfiniteQueryOptions, createQueryOptions } from "@connectrpc/connect-query";

import { ApiKeyService, AuditService, AuthService, UserService } from "./gen/mimir/v1/access_pb";
import { ModelService } from "./gen/mimir/v1/model_pb";
import { SettingsService } from "./gen/mimir/v1/settings_pb";
import { SignInService } from "./gen/mimir/v1/signin_pb";
import { BenchmarkService } from "./gen/mimir/v1/benchmark_pb";
import { ConnectionService } from "./gen/mimir/v1/connection_pb";
import { ScoringService } from "./gen/mimir/v1/scoring_pb";
import { VisitService } from "./gen/mimir/v1/visit_pb";
import { DocumentService } from "./gen/mimir/v1/document_pb";
import { SolutionService } from "./gen/mimir/v1/solution_pb";
import { DatasetService, TrainingService, type MediaView } from "./gen/mimir/v1/training_pb";
import { WebhookService } from "./gen/mimir/v1/webhook_pb";
import { TeamService } from "./gen/mimir/v1/team_pb";
import { TemplateService } from "./gen/mimir/v1/template_pb";
import { WorkerService } from "./gen/mimir/v1/worker_pb";
import { transport } from "./client";

// The lists of models and of runs leave out what can take long to read and
// only the page of one of them shows: getModel and getJob have it.
export const listModels = createQueryOptions(ModelService.method.listModels, { brief: true }, { transport });
// For a page that looks at what every model reads.
export const listModelColumns = createQueryOptions(ModelService.method.listModels, {}, { transport });
export const listArchitectures = createQueryOptions(ModelService.method.listArchitectures, {}, { transport });
export const getModel = (id: string) => createQueryOptions(ModelService.method.getModel, { id }, { transport });
export const modelQuality = (modelId: string) => createQueryOptions(ModelService.method.getModelQuality, { modelId }, { transport });
export const modelVersions = (modelId: string) => createQueryOptions(ModelService.method.listModelVersions, { modelId }, { transport });
export const modelTrial = (modelId: string) => createQueryOptions(ModelService.method.getModelTrial, { modelId }, { transport });
export const knownAnswers = (modelId: string) => createQueryOptions(ModelService.method.listKnownAnswers, { modelId }, { transport });
export const testQuestions = (modelId: string) => createQueryOptions(ModelService.method.listTestQuestions, { modelId }, { transport });
export const modelReviews = (modelId: string) => createQueryOptions(ModelService.method.listReviews, { modelId }, { transport });

export const getAbout = createQueryOptions(SettingsService.method.getAbout, {}, { transport });
export const getUpdates = createQueryOptions(SettingsService.method.getUpdates, {}, { transport });
export const setupState = createQueryOptions(AuthService.method.getSetupState, {}, { transport });
export const whoAmI = createQueryOptions(AuthService.method.whoAmI, {}, { transport });
export const listSessions = createQueryOptions(AuthService.method.listSessions, {}, { transport });
export const listUsers = createQueryOptions(UserService.method.listUsers, {}, { transport });
export const listApiKeys = createQueryOptions(ApiKeyService.method.listApiKeys, {}, { transport });
export const auditLog = createInfiniteQueryOptions(AuditService.method.listAuditEvents, { pageSize: 50, pageToken: "" }, {
  transport,
  pageParamKey: "pageToken",
  getNextPageParam: (last) => last.nextPageToken || undefined,
});

export const listWebhooks = createQueryOptions(WebhookService.method.listWebhooks, {}, { transport });
export const deliveries = (webhookId: string) =>
  createInfiniteQueryOptions(WebhookService.method.listDeliveries, { webhookId, pageSize: 25, pageToken: "" }, {
    transport,
    pageParamKey: "pageToken",
    getNextPageParam: (last) => last.nextPageToken || undefined,
  });
export const settings = createQueryOptions(SettingsService.method.getSettings, {}, { transport });
export const databaseInfo = createQueryOptions(SettingsService.method.getDatabaseInfo, {}, { transport });

export const listDatasets = createQueryOptions(DatasetService.method.listDatasets, {}, { transport });
export const getFetch = (id: string) => createQueryOptions(DatasetService.method.getFetch, { id }, { transport });
export const getDataset = (id: string) => createQueryOptions(DatasetService.method.getDataset, { id }, { transport });
export const datasetRows = (id: string, offset: number, limit: number, match?: { finding: string; column: string; values: string[] }) =>
  createQueryOptions(DatasetService.method.listDatasetRows, { id, offset: BigInt(offset), limit: BigInt(limit), match }, { transport });
export const listMedia = (id: string, view: MediaView, folder: string, offset: number, limit: number) =>
  createQueryOptions(DatasetService.method.listMedia, { id, view, folder, offset, limit }, { transport });
export const findAlike = (id: string, offset: number, limit: number) => createQueryOptions(DatasetService.method.findAlike, { id, offset, limit }, { transport });
export const findMisplaced = (id: string, offset: number, limit: number) => createQueryOptions(DatasetService.method.findMisplaced, { id, offset, limit }, { transport });
export const sortMedia = (id: string, sure: string, skip: string[], limit: number) => createQueryOptions(DatasetService.method.sortMedia, { id, sure, skip, limit }, { transport });
export const listModelData = createQueryOptions(DatasetService.method.listModelData, {}, { transport });
export const profileDataset = (id: string) => createQueryOptions(DatasetService.method.profileDataset, { id }, { transport });
export const exampleFiles = (modelId: string) => createQueryOptions(DatasetService.method.listExampleFiles, { modelId }, { transport });
export const listJobs = createQueryOptions(TrainingService.method.listJobs, { brief: true }, { transport });
export const getJob = (id: string) => createQueryOptions(TrainingService.method.getJob, { id }, { transport });
export const compareJobs = (ids: string[]) => createQueryOptions(TrainingService.method.compareJobs, { ids }, { transport });
export const getStudy = (jobId: string) => createQueryOptions(TrainingService.method.getStudy, { jobId }, { transport });
export const adviseKind = (datasetId: string, goal: string, number: boolean) => createQueryOptions(TrainingService.method.adviseKind, { datasetId, goal, number }, { transport });

export const listBenchmarks = createQueryOptions(BenchmarkService.method.listBenchmarks, {}, { transport });
export const getBenchmark = (id: string) => createQueryOptions(BenchmarkService.method.getBenchmark, { id }, { transport });

export const listScorings = createQueryOptions(ScoringService.method.listScorings, {}, { transport });
export const getScoring = (id: string) => createQueryOptions(ScoringService.method.getScoring, { id }, { transport });

export const listCollections = createQueryOptions(DocumentService.method.listCollections, {}, { transport });
export const getCollection = (id: string) => createQueryOptions(DocumentService.method.getCollection, { id }, { transport });

// Keys for refreshing after a change.
export const allModelQueries = createConnectQueryKey({ schema: ModelService, cardinality: undefined });
export const allUserQueries = createConnectQueryKey({ schema: UserService, cardinality: undefined });
export const allKeyQueries = createConnectQueryKey({ schema: ApiKeyService, cardinality: undefined });
export const allAuthQueries = createConnectQueryKey({ schema: AuthService, cardinality: undefined });
export const allWebhookQueries = createConnectQueryKey({ schema: WebhookService, cardinality: undefined });
export const allSettingsQueries = createConnectQueryKey({ schema: SettingsService, cardinality: undefined });
export const allBenchmarkQueries = createConnectQueryKey({ schema: BenchmarkService, cardinality: undefined });
export const allScoringQueries = createConnectQueryKey({ schema: ScoringService, cardinality: undefined });
export const allDocumentQueries = createConnectQueryKey({ schema: DocumentService, cardinality: undefined });
export const allDatasetQueries = createConnectQueryKey({ schema: DatasetService, cardinality: undefined });
export const listTeams = createQueryOptions(TeamService.method.listTeams, {}, { transport });
export const allTeamQueries = createConnectQueryKey({ schema: TeamService, cardinality: undefined });
export const usage = (month: string) => createQueryOptions(SettingsService.method.getUsage, { month }, { transport });
export const listWorkers = createQueryOptions(WorkerService.method.listWorkers, {}, { transport });
export const listWorkerChoices = createQueryOptions(WorkerService.method.listWorkerChoices, {}, { transport });
export const getWorker = (id: string, hours: number) => createQueryOptions(WorkerService.method.getWorker, { id, hours }, { transport });
export const cloudGpu = createQueryOptions(WorkerService.method.getCloudGpu, {}, { transport });
export const allWorkerQueries = createConnectQueryKey({ schema: WorkerService, cardinality: undefined });
export const allTrainingQueries = createConnectQueryKey({ schema: TrainingService, cardinality: undefined });
// The catalog only changes with the server, so it is fetched once.
export const listTemplates = { ...createQueryOptions(TemplateService.method.listTemplates, {}, { transport }), staleTime: Infinity };
export const signInOptions = createQueryOptions(SignInService.method.listSignInOptions, {}, { transport });
export const signInProviders = createQueryOptions(SignInService.method.listSignInProviders, {}, { transport });
export const allSignInQueries = createConnectQueryKey({ schema: SignInService, cardinality: undefined });

export const listSolutionPins = createQueryOptions(SolutionService.method.listSolutionPins, {}, { transport });
export const listSolutions = createQueryOptions(SolutionService.method.listSolutions, {}, { transport });
export const getSolution = (id: string) => createQueryOptions(SolutionService.method.getSolution, { id }, { transport });
export const listSolutionRuns = (id: string) => createQueryOptions(SolutionService.method.listSolutionRuns, { id }, { transport });
export const listVisitPlans = createQueryOptions(VisitService.method.listVisitPlans, {}, { transport });
export const getVisitPlan = (id: string) => createQueryOptions(VisitService.method.getVisitPlan, { id }, { transport });
export const planSalespeople = (q: { planId: string; area: string; search: string; needLook: boolean; order: string; pageSize: number; offset: number }) =>
  createQueryOptions(VisitService.method.listPlanSalespeople, q, { transport });
export const salespersonPlan = (planId: string, salespersonId: string) =>
  createQueryOptions(VisitService.method.getSalespersonPlan, { planId, salespersonId }, { transport });
export const listVisitForecasts = createQueryOptions(VisitService.method.listVisitForecasts, {}, { transport });
export const getVisitForecast = (id: string) => createQueryOptions(VisitService.method.getVisitForecast, { id }, { transport });
export const getVisitForecastProof = (id: string) => createQueryOptions(VisitService.method.getVisitForecastProof, { id }, { transport });
export const forecastCustomer = (forecastId: string, customerId: string) => createQueryOptions(VisitService.method.getForecastCustomer, { forecastId, customerId }, { transport });
export const visitPlanResults = (planId: string) => createQueryOptions(VisitService.method.getVisitPlanResults, { planId }, { transport });
export const allVisitQueries = createConnectQueryKey({ schema: VisitService, cardinality: undefined });

export const listConnections = createQueryOptions(ConnectionService.method.listConnections, {}, { transport });
export const getConnection = (id: string) => createQueryOptions(ConnectionService.method.getConnection, { id }, { transport });
export const listTables = (connectionId: string) => createQueryOptions(ConnectionService.method.listTables, { connectionId }, { transport });
export const allConnectionQueries = createConnectQueryKey({ schema: ConnectionService, cardinality: undefined });
export const draftTemplate = (modelId: string) => createQueryOptions(TemplateService.method.draftTemplate, { modelId }, { transport });
export const companyDaysOff = createQueryOptions(SettingsService.method.getCompanyDaysOff, {}, { transport });
