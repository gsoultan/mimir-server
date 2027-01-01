-- schema 58
CREATE TABLE "teams" (
    "id" text PRIMARY KEY,
    "name" text NOT NULL,
    "create_time" timestamp with time zone NOT NULL,
    CONSTRAINT "ck_teams_length_name_between_1_and_100" CHECK ((length(name) >= 1) AND (length(name) <= 100))
);
CREATE UNIQUE INDEX "uq_teams_name" ON "teams" ("name");
CREATE TABLE "users" (
    "id" text PRIMARY KEY,
    "email" text NOT NULL,
    "name" text NOT NULL,
    "password_hash" text NOT NULL,
    "role" integer NOT NULL,
    "all_models" boolean NOT NULL,
    "disabled" boolean NOT NULL DEFAULT false,
    "create_time" timestamp with time zone NOT NULL,
    "last_sign_in" timestamp with time zone,
    "totp_secret" text NOT NULL DEFAULT '',
    "totp_pending" text NOT NULL DEFAULT '',
    "totp_last_step" bigint NOT NULL DEFAULT 0,
    "team_id" text,
    CONSTRAINT "fk_users_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_users_length_email_between_3_and_254" CHECK ((length(email) >= 3) AND (length(email) <= 254)),
    CONSTRAINT "ck_users_length_name_between_1_and_100" CHECK ((length(name) >= 1) AND (length(name) <= 100)),
    CONSTRAINT "ck_users_password_hash" CHECK (password_hash <> ''::text),
    CONSTRAINT "ck_users_role_between_1_and_4" CHECK ((role >= 1) AND (role <= 4))
);
CREATE UNIQUE INDEX "uq_users_email" ON "users" ("email");
CREATE INDEX "ix_users_team_id_create_time_id" ON "users" ("team_id", "create_time", "id");
CREATE TABLE "api_keys" (
    "id" text PRIMARY KEY,
    "user_id" text NOT NULL,
    "name" text NOT NULL,
    "prefix" text NOT NULL,
    "secret_hash" text NOT NULL,
    "role" integer NOT NULL,
    "all_models" boolean NOT NULL,
    "create_time" timestamp with time zone NOT NULL,
    "last_used" timestamp with time zone,
    CONSTRAINT "fk_api_keys_user_id" FOREIGN KEY ("user_id") REFERENCES "users" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_api_keys_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_api_keys_role_between_1_and_4" CHECK (((role >= 1) AND (role <= 4)))
);
CREATE INDEX "ix_api_keys_user_id_create_time_id" ON "api_keys" ("user_id", "create_time" DESC, "id" DESC);
CREATE UNIQUE INDEX "uq_api_keys_secret_hash" ON "api_keys" ("secret_hash");
CREATE TABLE "architectures" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "title" text NOT NULL,
    "description" text NOT NULL DEFAULT ''::text,
    "input" text NOT NULL,
    "output" text NOT NULL,
    "items" integer NOT NULL DEFAULT 0,
    "created_by" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "ck_architectures_input_in_table_image_tensor" CHECK ((input = ANY (ARRAY['table'::text, 'image'::text, 'tensor'::text]))),
    CONSTRAINT "ck_architectures_items_between_0_and_100" CHECK (((items >= 0) AND (items <= 100))),
    CONSTRAINT "ck_architectures_length_description_500" CHECK ((length(description) <= 500)),
    CONSTRAINT "ck_architectures_length_title_between_1_and_100" CHECK (((length(title) >= 1) AND (length(title) <= 100))),
    CONSTRAINT "ck_architectures_name_a_z0_9_a_z0_9_0_39" CHECK ((name ~ '^[a-z0-9][a-z0-9-]{0,39}$'::text)),
    CONSTRAINT "ck_architectures_output_in_class_number_ranked" CHECK ((output = ANY (ARRAY['class'::text, 'number'::text, 'ranked'::text])))
);
CREATE UNIQUE INDEX "uq_architectures_name" ON "architectures" ("name");
CREATE TABLE "audit_events" (
    "id" text PRIMARY KEY,
    "time" timestamp with time zone NOT NULL,
    "actor" text NOT NULL,
    "action" text NOT NULL,
    "target" text NOT NULL DEFAULT ''::text,
    "detail" text NOT NULL DEFAULT ''::text,
    "team_id" text,
    CONSTRAINT "fk_audit_events_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id") ON DELETE SET NULL
);
CREATE INDEX "ix_audit_events_target_time_id" ON "audit_events" ("target", "time" DESC, "id" DESC);
CREATE INDEX "ix_audit_events_team_id_id" ON "audit_events" ("team_id", "id" DESC);
CREATE INDEX "ix_audit_events_time" ON "audit_events" USING brin ("time");
CREATE TABLE "benchmarks" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "description" text NOT NULL DEFAULT ''::text,
    "dataset_id" text NOT NULL,
    "target" text NOT NULL,
    "kind" text NOT NULL,
    "rows" bigint NOT NULL,
    "created_by" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "fk_benchmarks_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_benchmarks_kind_in_class_number_ranked" CHECK ((kind = ANY (ARRAY['class'::text, 'number'::text, 'ranked'::text]))),
    CONSTRAINT "ck_benchmarks_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_benchmarks_rows_1" CHECK ((rows >= 1))
);
CREATE INDEX "ix_benchmarks_dataset_id" ON "benchmarks" ("dataset_id");
CREATE INDEX "ix_benchmarks_team_id_create_time_id" ON "benchmarks" ("team_id", "create_time" DESC, "id" DESC);
CREATE TABLE "connections" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "kind" text NOT NULL,
    "settings" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "secret" text NOT NULL DEFAULT ''::text,
    "check_time" timestamp with time zone,
    "check_ok" boolean NOT NULL DEFAULT false,
    "check_message" text NOT NULL DEFAULT ''::text,
    "created_by" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "fk_connections_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_connections_kind_in_postgres_mysql_sqlite_s3_r2_other_webapi" CHECK ((kind = ANY (ARRAY['postgres'::text, 'mysql'::text, 'sqlite'::text, 's3'::text, 'r2'::text, 'other'::text, 'webapi'::text]))),
    CONSTRAINT "ck_connections_length_check_message_1000" CHECK ((length(check_message) <= 1000)),
    CONSTRAINT "ck_connections_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);
CREATE UNIQUE INDEX "uq_connections_team_id_name" ON "connections" ("team_id", "name");
CREATE TABLE "datasets" (
    "id" text PRIMARY KEY,
    "name" text NOT NULL,
    "kind" integer NOT NULL,
    "rows" bigint NOT NULL,
    "features" text[] NOT NULL DEFAULT '{}'::text[],
    "labels" text[] NOT NULL DEFAULT '{}'::text[],
    "input_shape" bigint[] NOT NULL DEFAULT '{}'::bigint[],
    "target" text NOT NULL DEFAULT ''::text,
    "size_bytes" bigint NOT NULL DEFAULT 0,
    "create_time" timestamp with time zone NOT NULL,
    "driver" text NOT NULL DEFAULT ''::text,
    "dsn" text NOT NULL DEFAULT ''::text,
    "source_query" text NOT NULL DEFAULT ''::text,
    "refresh_time" timestamp with time zone,
    "team_id" text,
    "columns" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "number_target" boolean NOT NULL DEFAULT false,
    "skipped" bigint NOT NULL DEFAULT 0,
    "made_from" text NOT NULL DEFAULT ''::text,
    "connection_id" text NOT NULL DEFAULT ''::text,
    "version_of" text NOT NULL DEFAULT ''::text,
    "forecast_id" text NOT NULL DEFAULT ''::text,
    "sample" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "fixes" jsonb NOT NULL DEFAULT '[]'::jsonb,
    CONSTRAINT "fk_datasets_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_datasets_kind_between_1_and_7" CHECK (((kind >= 1) AND (kind <= 7))),
    CONSTRAINT "ck_datasets_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);
CREATE INDEX "ix_datasets_connection_id" ON "datasets" ("connection_id");
CREATE INDEX "ix_datasets_forecast_id" ON "datasets" ("forecast_id");
CREATE INDEX "ix_datasets_team_id_create_time_id" ON "datasets" ("team_id", "create_time" DESC, "id" DESC);
CREATE INDEX "ix_datasets_version_of" ON "datasets" ("version_of");
CREATE TABLE "models" (
    "id" text PRIMARY KEY,
    "name" text NOT NULL,
    "description" text NOT NULL DEFAULT ''::text,
    "architecture" text NOT NULL,
    "size_bytes" bigint NOT NULL,
    "sha256" text NOT NULL,
    "create_time" timestamp with time zone NOT NULL,
    "update_time" timestamp with time zone NOT NULL,
    "input_shape" bigint[] NOT NULL DEFAULT '{}'::bigint[],
    "labels" text[] NOT NULL DEFAULT '{}'::text[],
    "features" text[] NOT NULL DEFAULT '{}'::text[],
    "job_id" text NOT NULL DEFAULT ''::text,
    "accuracy" double precision NOT NULL DEFAULT 0,
    "team_id" text,
    "worker_id" text NOT NULL DEFAULT ''::text,
    "columns" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "instructions" text NOT NULL DEFAULT ''::text,
    "temperature" double precision NOT NULL DEFAULT 0.7,
    "max_tokens" integer NOT NULL DEFAULT 256,
    "on_device" boolean NOT NULL DEFAULT false,
    "version_id" text NOT NULL DEFAULT ''::text,
    "base_model_id" text NOT NULL DEFAULT ''::text,
    "trial_version_id" text NOT NULL DEFAULT ''::text,
    "trial_share" integer NOT NULL DEFAULT 0,
    "trial_shadow" boolean NOT NULL DEFAULT false,
    "trial_start" timestamp with time zone,
    "new_version_share" integer NOT NULL DEFAULT 0,
    "renew_every_seconds" bigint NOT NULL DEFAULT 0,
    "renew_use" integer NOT NULL DEFAULT 0,
    "renew_warned_for" timestamp with time zone,
    "cutoff_label" text NOT NULL DEFAULT ''::text,
    "cutoff_percent" integer NOT NULL DEFAULT 0,
    "review_below" integer NOT NULL DEFAULT 0,
    "retrain_on_alert" boolean NOT NULL DEFAULT false,
    "piece" bigint NOT NULL DEFAULT 0,
    "shown" integer NOT NULL DEFAULT 0,
    CONSTRAINT "fk_models_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_models_architecture" CHECK ((architecture <> ''::text)),
    CONSTRAINT "ck_models_cutoff_label_and_cutoff_percent_0_or_cutoff__3cf15796" CHECK ((((cutoff_label = ''::text) AND (cutoff_percent = 0)) OR ((cutoff_label <> ''::text) AND (cutoff_percent >= 1) AND (cutoff_percent <= 99)))),
    CONSTRAINT "ck_models_length_description_500" CHECK ((length(description) <= 500)),
    CONSTRAINT "ck_models_length_instructions_8000" CHECK ((length(instructions) <= 8000)),
    CONSTRAINT "ck_models_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_models_length_sha256_64" CHECK ((length(sha256) = 64)),
    CONSTRAINT "ck_models_max_tokens_1_and_max_tokens_1024" CHECK (((max_tokens >= 1) AND (max_tokens <= 1024))),
    CONSTRAINT "ck_models_new_version_share_0_and_new_version_share_100" CHECK (((new_version_share >= 0) AND (new_version_share <= 100))),
    CONSTRAINT "ck_models_renew_every_seconds_0_and_renew_every_second_da822642" CHECK (((renew_every_seconds >= 0) AND (renew_every_seconds <= 31622400))),
    CONSTRAINT "ck_models_renew_use_between_0_and_2" CHECK (((renew_use >= 0) AND (renew_use <= 2))),
    CONSTRAINT "ck_models_review_below_0_and_review_below_99" CHECK (((review_below >= 0) AND (review_below <= 99))),
    CONSTRAINT "ck_models_size_bytes_0" CHECK ((size_bytes > 0)),
    CONSTRAINT "ck_models_temperature_0_and_temperature_2" CHECK (((temperature >= (0)::double precision) AND (temperature <= (2)::double precision))),
    CONSTRAINT "ck_models_trial_share_0_and_trial_share_100" CHECK (((trial_share >= 0) AND (trial_share <= 100)))
);
CREATE INDEX "ix_models_base_model_id_id" ON "models" ("base_model_id", "id") WHERE base_model_id <> ''::text;
CREATE INDEX "ix_models_team_id_create_time_id" ON "models" ("team_id", "create_time" DESC, "id" DESC);
CREATE INDEX "ix_models_worker_id" ON "models" ("worker_id");
CREATE TABLE "answers" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "model_id" text NOT NULL,
    "version_id" text NOT NULL DEFAULT ''::text,
    "label" text NOT NULL DEFAULT ''::text,
    "value" double precision NOT NULL DEFAULT 0,
    "confidence" double precision NOT NULL DEFAULT 0,
    "fields" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "feedback_time" timestamp with time zone,
    "truth_label" text NOT NULL DEFAULT ''::text,
    "truth_value" double precision NOT NULL DEFAULT 0,
    "correct" boolean NOT NULL DEFAULT false,
    "shadow_of" text NOT NULL DEFAULT ''::text,
    "agrees" boolean NOT NULL DEFAULT false,
    "looks" jsonb,
    CONSTRAINT "fk_answers_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_answers_length_label_200" CHECK ((length(label) <= 200)),
    CONSTRAINT "ck_answers_length_truth_label_200" CHECK ((length(truth_label) <= 200))
);
CREATE INDEX "ix_answers_create_time" ON "answers" USING brin ("create_time");
CREATE INDEX "ix_answers_model_id_create_time" ON "answers" ("model_id", "create_time" DESC);
CREATE INDEX "ix_answers_shadow_of" ON "answers" ("shadow_of") WHERE shadow_of <> ''::text;
CREATE TABLE "answer_days" (
    "model_id" text NOT NULL,
    "day" timestamp with time zone NOT NULL,
    "answers" bigint NOT NULL DEFAULT 0,
    "feedback" bigint NOT NULL DEFAULT 0,
    "correct" bigint NOT NULL DEFAULT 0,
    PRIMARY KEY ("model_id", "day"),
    CONSTRAINT "fk_answer_days_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_answer_days_answers_0_and_feedback_0_and_correct_0" CHECK (((answers >= 0) AND (feedback >= 0) AND (correct >= 0)))
);
CREATE INDEX "ix_answer_days_day" ON "answer_days" ("day");
CREATE TABLE "api_key_models" (
    "key_id" text NOT NULL,
    "model_id" text NOT NULL,
    PRIMARY KEY ("key_id", "model_id"),
    CONSTRAINT "fk_api_key_models_key_id" FOREIGN KEY ("key_id") REFERENCES "api_keys" ("id") ON DELETE CASCADE,
    CONSTRAINT "fk_api_key_models_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE
);
CREATE INDEX "ix_api_key_models_model_id" ON "api_key_models" ("model_id");
CREATE TABLE "benchmark_scores" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "benchmark_id" text NOT NULL,
    "model_id" text NOT NULL,
    "weights_sha" text NOT NULL DEFAULT ''::text,
    "status" integer NOT NULL,
    "error" text NOT NULL DEFAULT ''::text,
    "report" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "headline" double precision NOT NULL DEFAULT 0,
    "scored_at" timestamp with time zone,
    CONSTRAINT "fk_benchmark_scores_benchmark_id" FOREIGN KEY ("benchmark_id") REFERENCES "benchmarks" ("id") ON DELETE CASCADE,
    CONSTRAINT "fk_benchmark_scores_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_benchmark_scores_status_between_1_and_5" CHECK (((status >= 1) AND (status <= 5)))
);
CREATE INDEX "ix_benchmark_scores_model_id" ON "benchmark_scores" ("model_id");
CREATE UNIQUE INDEX "uq_benchmark_scores_benchmark_id_model_id" ON "benchmark_scores" ("benchmark_id", "model_id");
CREATE TABLE "collections" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "embedding_model_id" text NOT NULL,
    "language_model_id" text NOT NULL DEFAULT ''::text,
    "instructions" text NOT NULL DEFAULT ''::text,
    "created_by" text NOT NULL DEFAULT ''::text,
    "kind" text NOT NULL DEFAULT 'documents'::text,
    "speech_model_id" text NOT NULL DEFAULT ''::text,
    "rerank_model_id" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "fk_collections_embedding_model_id" FOREIGN KEY ("embedding_model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "fk_collections_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_collections_kind_in_documents_photos" CHECK ((kind = ANY (ARRAY['documents'::text, 'photos'::text]))),
    CONSTRAINT "ck_collections_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);
CREATE INDEX "ix_collections_embedding_model_id" ON "collections" ("embedding_model_id");
CREATE INDEX "ix_collections_team_id_name_id" ON "collections" ("team_id", "name", "id");
CREATE TABLE "data_checks" (
    "model_id" text PRIMARY KEY,
    "version_id" text NOT NULL DEFAULT ''::text,
    "baseline" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "check_time" timestamp with time zone NOT NULL,
    "questions" bigint NOT NULL DEFAULT 0,
    "changes" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "alert_time" timestamp with time zone,
    "alert_columns" text[] NOT NULL DEFAULT '{}'::text[],
    CONSTRAINT "fk_data_checks_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_data_checks_questions_0" CHECK ((questions >= 0))
);
CREATE TABLE "documents" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "collection_id" text NOT NULL,
    "kind" text NOT NULL,
    "bytes" bigint NOT NULL DEFAULT 0,
    "status" integer NOT NULL,
    "error" text NOT NULL DEFAULT ''::text,
    "passages" bigint NOT NULL DEFAULT 0,
    "created_by" text NOT NULL DEFAULT ''::text,
    "end_time" timestamp with time zone,
    CONSTRAINT "fk_documents_collection_id" FOREIGN KEY ("collection_id") REFERENCES "collections" ("id") ON DELETE CASCADE,
    CONSTRAINT "fk_documents_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_documents_bytes_0_and_passages_0" CHECK (((bytes >= 0) AND (passages >= 0))),
    CONSTRAINT "ck_documents_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_documents_status_between_1_and_5" CHECK (((status >= 1) AND (status <= 5)))
);
CREATE INDEX "ix_documents_collection_id_create_time_id" ON "documents" ("collection_id", "create_time" DESC, "id" DESC);
CREATE INDEX "ix_documents_status_create_time_id" ON "documents" ("status", "create_time", "id");
CREATE INDEX "ix_documents_team_id_collection_id" ON "documents" ("team_id", "collection_id");
CREATE TABLE "example_files" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "model_id" text NOT NULL,
    "dataset_id" text NOT NULL,
    "job_id" text NOT NULL DEFAULT ''::text,
    "file_name" text NOT NULL DEFAULT ''::text,
    "sha256" text NOT NULL,
    "use" integer NOT NULL,
    "rows" bigint NOT NULL,
    "added_rows" bigint NOT NULL,
    "duplicates" bigint NOT NULL DEFAULT 0,
    "created_by" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "fk_example_files_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_example_files_length_file_name_255" CHECK ((length(file_name) <= 255)),
    CONSTRAINT "ck_example_files_length_sha256_64" CHECK ((length(sha256) = 64)),
    CONSTRAINT "ck_example_files_rows_0_and_added_rows_0_and_duplicates_0" CHECK (((rows >= 0) AND (added_rows >= 0) AND (duplicates >= 0))),
    CONSTRAINT "ck_example_files_use_between_1_and_2" CHECK (((use >= 1) AND (use <= 2)))
);
CREATE INDEX "ix_example_files_model_id_create_time_id" ON "example_files" ("model_id", "create_time" DESC, "id" DESC);
CREATE TABLE "known_answers" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "model_id" text NOT NULL,
    "match" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "label" text NOT NULL DEFAULT ''::text,
    "value" double precision NOT NULL DEFAULT 0,
    "note" text NOT NULL DEFAULT ''::text,
    "hits" bigint NOT NULL DEFAULT 0,
    "last_hit_time" timestamp with time zone,
    "created_by" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "fk_known_answers_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_known_answers_hits_0" CHECK ((hits >= 0)),
    CONSTRAINT "ck_known_answers_length_label_200" CHECK ((length(label) <= 200)),
    CONSTRAINT "ck_known_answers_length_note_500" CHECK ((length(note) <= 500))
);
CREATE INDEX "ix_known_answers_model_id_create_time_id" ON "known_answers" ("model_id", "create_time", "id");
CREATE TABLE "model_versions" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "model_id" text NOT NULL,
    "number" integer NOT NULL,
    "source" integer NOT NULL,
    "size_bytes" bigint NOT NULL,
    "sha256" text NOT NULL,
    "input_shape" bigint[] NOT NULL DEFAULT '{}'::bigint[],
    "labels" text[] NOT NULL DEFAULT '{}'::text[],
    "features" text[] NOT NULL DEFAULT '{}'::text[],
    "columns" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "job_id" text NOT NULL DEFAULT ''::text,
    "accuracy" double precision NOT NULL DEFAULT 0,
    "note" text NOT NULL DEFAULT ''::text,
    "piece" bigint NOT NULL DEFAULT 0,
    "shown" integer NOT NULL DEFAULT 0,
    CONSTRAINT "fk_model_versions_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_model_versions_length_note_500" CHECK ((length(note) <= 500)),
    CONSTRAINT "ck_model_versions_length_sha256_64" CHECK ((length(sha256) = 64)),
    CONSTRAINT "ck_model_versions_number_1" CHECK ((number >= 1)),
    CONSTRAINT "ck_model_versions_size_bytes_0" CHECK ((size_bytes > 0)),
    CONSTRAINT "ck_model_versions_source_between_1_and_3" CHECK (((source >= 1) AND (source <= 3)))
);
CREATE UNIQUE INDEX "ix_model_versions_model_id_number" ON "model_versions" ("model_id", "number");
CREATE TABLE "passages" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "document_id" text NOT NULL,
    "collection_id" text NOT NULL,
    "number" integer NOT NULL,
    "text" text NOT NULL,
    "vector" bytea,
    "search" tsvector GENERATED ALWAYS AS (to_tsvector('english'::regconfig, text)) STORED NOT NULL,
    "start_seconds" double precision NOT NULL DEFAULT 0,
    "end_seconds" double precision NOT NULL DEFAULT 0,
    CONSTRAINT "fk_passages_collection_id" FOREIGN KEY ("collection_id") REFERENCES "collections" ("id") ON DELETE CASCADE,
    CONSTRAINT "fk_passages_document_id" FOREIGN KEY ("document_id") REFERENCES "documents" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_passages_number_1" CHECK ((number >= 1)),
    CONSTRAINT "ck_passages_start_seconds_0_and_end_seconds_start_seconds" CHECK (((start_seconds >= (0)::double precision) AND (end_seconds >= start_seconds)))
);
CREATE INDEX "ix_passages_collection_id" ON "passages" ("collection_id");
CREATE INDEX "ix_passages_document_id" ON "passages" ("document_id");
CREATE INDEX "ix_passages_search" ON "passages" USING gin ("search");
CREATE TABLE "recovery_codes" (
    "user_id" text NOT NULL,
    "code_hash" text NOT NULL,
    PRIMARY KEY ("user_id", "code_hash"),
    CONSTRAINT "fk_recovery_codes_user_id" FOREIGN KEY ("user_id") REFERENCES "users" ("id") ON DELETE CASCADE
);
CREATE TABLE "scorings" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "model_id" text NOT NULL,
    "dataset_id" text NOT NULL DEFAULT ''::text,
    "driver" text NOT NULL DEFAULT ''::text,
    "dsn" text NOT NULL DEFAULT ''::text,
    "source_query" text NOT NULL DEFAULT ''::text,
    "status" integer NOT NULL,
    "error" text NOT NULL DEFAULT ''::text,
    "rows" bigint NOT NULL DEFAULT 0,
    "done" bigint NOT NULL DEFAULT 0,
    "failed" bigint NOT NULL DEFAULT 0,
    "columns" text[] NOT NULL DEFAULT '{}'::text[],
    "result_bytes" bigint NOT NULL DEFAULT 0,
    "version_id" text NOT NULL DEFAULT ''::text,
    "created_by" text NOT NULL DEFAULT ''::text,
    "start_time" timestamp with time zone,
    "end_time" timestamp with time zone,
    "repeat_seconds" bigint NOT NULL DEFAULT 0,
    "next_run" timestamp with time zone,
    "runs" bigint NOT NULL DEFAULT 0,
    "connection_id" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "fk_scorings_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "fk_scorings_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_scorings_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_scorings_rows_0_and_done_0_and_failed_0_and_repeat_seconds_0" CHECK (((rows >= 0) AND (done >= 0) AND (failed >= 0) AND (repeat_seconds >= 0))),
    CONSTRAINT "ck_scorings_status_between_1_and_5" CHECK (((status >= 1) AND (status <= 5)))
);
CREATE INDEX "ix_scorings_connection_id" ON "scorings" ("connection_id");
CREATE INDEX "ix_scorings_model_id" ON "scorings" ("model_id");
CREATE INDEX "ix_scorings_next_run_id" ON "scorings" ("next_run", "id") WHERE repeat_seconds > 0;
CREATE INDEX "ix_scorings_status_create_time_id" ON "scorings" ("status", "create_time", "id");
CREATE INDEX "ix_scorings_team_id_create_time_id" ON "scorings" ("team_id", "create_time" DESC, "id" DESC);
CREATE TABLE "sessions" (
    "id" text PRIMARY KEY,
    "token_hash" text NOT NULL,
    "user_id" text NOT NULL,
    "agent_hash" text NOT NULL,
    "device" text NOT NULL DEFAULT ''::text,
    "ip" text NOT NULL DEFAULT ''::text,
    "pending" boolean NOT NULL DEFAULT false,
    "create_time" timestamp with time zone NOT NULL,
    "last_seen" timestamp with time zone NOT NULL,
    "expire_time" timestamp with time zone NOT NULL,
    CONSTRAINT "fk_sessions_user_id" FOREIGN KEY ("user_id") REFERENCES "users" ("id") ON DELETE CASCADE
);
CREATE INDEX "ix_sessions_expire_time" ON "sessions" ("expire_time");
CREATE INDEX "ix_sessions_user_id" ON "sessions" ("user_id");
CREATE UNIQUE INDEX "uq_sessions_token_hash" ON "sessions" ("token_hash");
CREATE TABLE "settings" (
    "key" text PRIMARY KEY,
    "value" text NOT NULL
);
CREATE TABLE "sign_in_identities" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "user_id" text NOT NULL,
    "issuer" text NOT NULL,
    "subject" text NOT NULL,
    "email" text NOT NULL DEFAULT ''::text,
    "last_sign_in" timestamp with time zone NOT NULL,
    CONSTRAINT "fk_sign_in_identities_user_id" FOREIGN KEY ("user_id") REFERENCES "users" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_sign_in_identities_issuer_and_subject" CHECK (((issuer <> ''::text) AND (subject <> ''::text)))
);
CREATE INDEX "ix_sign_in_identities_user_id" ON "sign_in_identities" ("user_id");
CREATE UNIQUE INDEX "uq_sign_in_identities_issuer_subject" ON "sign_in_identities" ("issuer", "subject");
CREATE TABLE "solutions" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "about" text NOT NULL DEFAULT ''::text,
    "dataset_id" text NOT NULL DEFAULT ''::text,
    "steps" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "created_by" text NOT NULL DEFAULT ''::text,
    "driver" text NOT NULL DEFAULT ''::text,
    "dsn" text NOT NULL DEFAULT ''::text,
    "connection_id" text NOT NULL DEFAULT ''::text,
    "source_query" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "fk_solutions_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_solutions_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);
CREATE INDEX "ix_solutions_connection_id" ON "solutions" ("connection_id");
CREATE INDEX "ix_solutions_team_id_create_time_id" ON "solutions" ("team_id", "create_time" DESC, "id" DESC);
CREATE TABLE "solution_pins" (
    "user_id" text NOT NULL,
    "kind" text NOT NULL,
    "ref" text NOT NULL DEFAULT ''::text,
    "position" integer NOT NULL,
    PRIMARY KEY ("user_id", "kind", "ref"),
    CONSTRAINT "fk_solution_pins_user_id" FOREIGN KEY ("user_id") REFERENCES "users" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_solution_pins_kind_in_own_forecast_visits_documents_ask" CHECK ((kind = ANY (ARRAY['own'::text, 'forecast'::text, 'visits'::text, 'documents'::text, 'ask'::text])))
);
CREATE TABLE "solution_runs" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "solution_id" text NOT NULL,
    "source" text NOT NULL DEFAULT 'saved'::text,
    "status" integer NOT NULL,
    "error" text NOT NULL DEFAULT ''::text,
    "rows" bigint NOT NULL DEFAULT 0,
    "done" bigint NOT NULL DEFAULT 0,
    "failed" bigint NOT NULL DEFAULT 0,
    "columns" text[] NOT NULL DEFAULT '{}'::text[],
    "results" bigint NOT NULL DEFAULT 0,
    "keys" bigint NOT NULL DEFAULT 0,
    "result_bytes" bigint NOT NULL DEFAULT 0,
    "notes" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "created_by" text NOT NULL DEFAULT ''::text,
    "start_time" timestamp with time zone,
    "end_time" timestamp with time zone,
    CONSTRAINT "fk_solution_runs_solution_id" FOREIGN KEY ("solution_id") REFERENCES "solutions" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_solution_runs_rows_0_and_done_0_and_failed_0_and_re_79429460" CHECK (((rows >= 0) AND (done >= 0) AND (failed >= 0) AND (results >= 0) AND (keys >= 0))),
    CONSTRAINT "ck_solution_runs_source_in_saved_upload" CHECK ((source = ANY (ARRAY['saved'::text, 'upload'::text]))),
    CONSTRAINT "ck_solution_runs_status_between_1_and_5" CHECK (((status >= 1) AND (status <= 5)))
);
CREATE INDEX "ix_solution_runs_solution_id_create_time_id" ON "solution_runs" ("solution_id", "create_time" DESC, "id" DESC);
CREATE INDEX "ix_solution_runs_status_create_time_id" ON "solution_runs" ("status", "create_time", "id");
CREATE TABLE "test_questions" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "model_id" text NOT NULL,
    "fields" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "label" text NOT NULL DEFAULT ''::text,
    "value" double precision NOT NULL DEFAULT 0,
    "note" text NOT NULL DEFAULT ''::text,
    "created_by" text NOT NULL DEFAULT ''::text,
    CONSTRAINT "fk_test_questions_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_test_questions_length_label_200" CHECK ((length(label) <= 200)),
    CONSTRAINT "ck_test_questions_length_note_500" CHECK ((length(note) <= 500))
);
CREATE INDEX "ix_test_questions_model_id_create_time_id" ON "test_questions" ("model_id", "create_time", "id");
CREATE TABLE "training_jobs" (
    "id" text PRIMARY KEY,
    "name" text NOT NULL,
    "description" text NOT NULL DEFAULT ''::text,
    "architecture" text NOT NULL,
    "dataset_id" text NOT NULL,
    "epochs" bigint NOT NULL,
    "batch_size" bigint NOT NULL,
    "learning_rate" double precision NOT NULL,
    "hold_out" double precision NOT NULL,
    "status" integer NOT NULL,
    "error" text NOT NULL DEFAULT ''::text,
    "epoch" bigint NOT NULL DEFAULT 0,
    "step" bigint NOT NULL DEFAULT 0,
    "steps_per_epoch" bigint NOT NULL DEFAULT 0,
    "history" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "model_id" text NOT NULL DEFAULT ''::text,
    "worker" text NOT NULL DEFAULT ''::text,
    "created_by" text NOT NULL DEFAULT ''::text,
    "create_time" timestamp with time zone NOT NULL,
    "start_time" timestamp with time zone,
    "end_time" timestamp with time zone,
    "repeat_seconds" bigint NOT NULL DEFAULT 0,
    "next_run" timestamp with time zone,
    "parent_id" text NOT NULL DEFAULT ''::text,
    "base_model_id" text NOT NULL DEFAULT ''::text,
    "note" text NOT NULL DEFAULT ''::text,
    "team_id" text,
    "run_on" text NOT NULL DEFAULT ''::text,
    "layers" text NOT NULL DEFAULT ''::text,
    "min_new_rows" bigint NOT NULL DEFAULT 0,
    "trained_rows" bigint NOT NULL DEFAULT 0,
    "check_time" timestamp with time zone,
    "check_note" text NOT NULL DEFAULT ''::text,
    "report" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "start_from" text NOT NULL DEFAULT ''::text,
    "balance" boolean NOT NULL DEFAULT false,
    "rules" text NOT NULL DEFAULT ''::text,
    "groups" bigint NOT NULL DEFAULT 0,
    "study_of" text NOT NULL DEFAULT ''::text,
    "also" text NOT NULL DEFAULT ''::text,
    "days_off" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "workers" bigint NOT NULL DEFAULT 0,
    "fresh" boolean NOT NULL DEFAULT false,
    "forecast_id" text NOT NULL DEFAULT ''::text,
    "learn_all" boolean NOT NULL DEFAULT false,
    "look_closely" bigint NOT NULL DEFAULT 0,
    "keep_together" text NOT NULL DEFAULT ''::text,
    "accuracy" double precision,
    CONSTRAINT "fk_training_jobs_dataset_id" FOREIGN KEY ("dataset_id") REFERENCES "datasets" ("id") ON DELETE RESTRICT,
    CONSTRAINT "fk_training_jobs_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_training_jobs_groups_0_or_groups_between_2_and_8" CHECK (((groups = 0) OR ((groups >= 2) AND (groups <= 8)))),
    CONSTRAINT "ck_training_jobs_length_also_4000" CHECK ((length(also) <= 4000)),
    CONSTRAINT "ck_training_jobs_length_layers_200" CHECK ((length(layers) <= 200)),
    CONSTRAINT "ck_training_jobs_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_training_jobs_length_rules_4000" CHECK ((length(rules) <= 4000)),
    CONSTRAINT "ck_training_jobs_min_new_rows_0" CHECK ((min_new_rows >= 0)),
    CONSTRAINT "ck_training_jobs_status_between_1_and_5" CHECK (((status >= 1) AND (status <= 5))),
    CONSTRAINT "ck_training_jobs_workers_between_0_and_16" CHECK (((workers >= 0) AND (workers <= 16)))
);
CREATE INDEX "ix_training_jobs_dataset_id" ON "training_jobs" ("dataset_id");
CREATE INDEX "ix_training_jobs_next_run_id" ON "training_jobs" ("next_run", "id") WHERE repeat_seconds > 0;
CREATE INDEX "ix_training_jobs_run_on" ON "training_jobs" ("run_on");
CREATE INDEX "ix_training_jobs_status_create_time_id" ON "training_jobs" ("status", "create_time", "id");
CREATE INDEX "ix_training_jobs_study_of_create_time_id" ON "training_jobs" ("study_of", "create_time" DESC, "id" DESC) WHERE study_of <> ''::text;
CREATE INDEX "ix_training_jobs_team_id_create_time_id" ON "training_jobs" ("team_id", "create_time" DESC, "id" DESC);
CREATE INDEX "ix_training_jobs_worker" ON "training_jobs" ("worker");
CREATE TABLE "usage" (
    "month" text NOT NULL,
    "user_id" text NOT NULL,
    "key_id" text NOT NULL DEFAULT ''::text,
    "key_name" text NOT NULL DEFAULT ''::text,
    "predictions" bigint NOT NULL DEFAULT 0,
    PRIMARY KEY ("month", "user_id", "key_id"),
    CONSTRAINT "fk_usage_user_id" FOREIGN KEY ("user_id") REFERENCES "users" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_usage_length_month_7" CHECK ((length(month) = 7))
);
CREATE INDEX "ix_usage_user_id" ON "usage" ("user_id");
CREATE TABLE "user_models" (
    "user_id" text NOT NULL,
    "model_id" text NOT NULL,
    PRIMARY KEY ("user_id", "model_id"),
    CONSTRAINT "fk_user_models_model_id" FOREIGN KEY ("model_id") REFERENCES "models" ("id") ON DELETE CASCADE,
    CONSTRAINT "fk_user_models_user_id" FOREIGN KEY ("user_id") REFERENCES "users" ("id") ON DELETE CASCADE
);
CREATE INDEX "ix_user_models_model_id" ON "user_models" ("model_id");
CREATE TABLE "user_templates" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "body" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "private" boolean NOT NULL DEFAULT false,
    "created_by" text NOT NULL DEFAULT ''::text,
    "update_time" timestamp with time zone NOT NULL,
    CONSTRAINT "fk_user_templates_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_user_templates_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);
CREATE UNIQUE INDEX "uq_user_templates_team_id_name" ON "user_templates" ("team_id", "name");
CREATE TABLE "visit_forecasts" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "driver" text NOT NULL DEFAULT ''::text,
    "dsn" text NOT NULL DEFAULT ''::text,
    "orders_query" text NOT NULL DEFAULT ''::text,
    "visits_query" text NOT NULL DEFAULT ''::text,
    "findings" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "chance_job_id" text NOT NULL DEFAULT ''::text,
    "amount_job_id" text NOT NULL DEFAULT ''::text,
    "chance_model_id" text NOT NULL DEFAULT ''::text,
    "amount_model_id" text NOT NULL DEFAULT ''::text,
    "error" text NOT NULL DEFAULT ''::text,
    "created_by" text NOT NULL DEFAULT ''::text,
    "taught_at" timestamp with time zone,
    "teaches" bigint NOT NULL DEFAULT 0,
    "repeat_seconds" bigint NOT NULL DEFAULT 0,
    "next_run" timestamp with time zone,
    "history_months" bigint NOT NULL DEFAULT 0,
    "proof" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "connection_id" text NOT NULL DEFAULT ''::text,
    "promos_query" text NOT NULL DEFAULT ''::text,
    "days_off_query" text NOT NULL DEFAULT ''::text,
    "question" text NOT NULL DEFAULT ''::text,
    "recent_days" bigint NOT NULL DEFAULT 0,
    "longer_days" bigint NOT NULL DEFAULT 0,
    "average_days" bigint NOT NULL DEFAULT 0,
    "ahead_days" bigint NOT NULL DEFAULT 0,
    "spec" jsonb NOT NULL DEFAULT '{}'::jsonb,
    CONSTRAINT "fk_visit_forecasts_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_visit_forecasts_history_months_0" CHECK ((history_months >= 0)),
    CONSTRAINT "ck_visit_forecasts_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_visit_forecasts_question_in_chance_amount" CHECK ((question = ANY (ARRAY[''::text, 'chance'::text, 'amount'::text]))),
    CONSTRAINT "ck_visit_forecasts_recent_days_0_and_longer_days_0_and_c6c5f6be" CHECK (((recent_days >= 0) AND (longer_days >= 0) AND (average_days >= 0) AND (ahead_days >= 0))),
    CONSTRAINT "ck_visit_forecasts_teaches_0_and_repeat_seconds_0" CHECK (((teaches >= 0) AND (repeat_seconds >= 0)))
);
CREATE INDEX "ix_visit_forecasts_connection_id" ON "visit_forecasts" ("connection_id");
CREATE INDEX "ix_visit_forecasts_next_run_id" ON "visit_forecasts" ("next_run", "id") WHERE repeat_seconds > 0;
CREATE INDEX "ix_visit_forecasts_team_id_create_time_id" ON "visit_forecasts" ("team_id", "create_time" DESC, "id" DESC);
CREATE TABLE "visit_plans" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "name" text NOT NULL,
    "team_id" text,
    "model_id" text NOT NULL DEFAULT ''::text,
    "dataset_id" text NOT NULL DEFAULT ''::text,
    "driver" text NOT NULL DEFAULT ''::text,
    "dsn" text NOT NULL DEFAULT ''::text,
    "customers_query" text NOT NULL DEFAULT ''::text,
    "salespeople_query" text NOT NULL DEFAULT ''::text,
    "settings" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "status" integer NOT NULL,
    "error" text NOT NULL DEFAULT ''::text,
    "stage" text NOT NULL DEFAULT ''::text,
    "done" bigint NOT NULL DEFAULT 0,
    "total" bigint NOT NULL DEFAULT 0,
    "start_date" text NOT NULL DEFAULT ''::text,
    "end_date" text NOT NULL DEFAULT ''::text,
    "customers" bigint NOT NULL DEFAULT 0,
    "left_out" bigint NOT NULL DEFAULT 0,
    "unassigned" bigint NOT NULL DEFAULT 0,
    "unplaced" bigint NOT NULL DEFAULT 0,
    "failed" bigint NOT NULL DEFAULT 0,
    "salespeople" bigint NOT NULL DEFAULT 0,
    "visits" bigint NOT NULL DEFAULT 0,
    "km" double precision NOT NULL DEFAULT 0,
    "covered" double precision NOT NULL DEFAULT 0,
    "need_look" bigint NOT NULL DEFAULT 0,
    "warnings" text[] NOT NULL DEFAULT '{}'::text[],
    "areas" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "created_by" text NOT NULL DEFAULT ''::text,
    "start_time" timestamp with time zone,
    "end_time" timestamp with time zone,
    "repeat_seconds" bigint NOT NULL DEFAULT 0,
    "schedule" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "next_run" timestamp with time zone,
    "runs" bigint NOT NULL DEFAULT 0,
    "connection_id" text NOT NULL DEFAULT ''::text,
    "days_off" jsonb NOT NULL DEFAULT '[]'::jsonb,
    "work_days" bigint NOT NULL DEFAULT 0,
    CONSTRAINT "fk_visit_plans_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id"),
    CONSTRAINT "ck_visit_plans_done_0_and_total_0_and_repeat_seconds_0" CHECK (((done >= 0) AND (total >= 0) AND (repeat_seconds >= 0))),
    CONSTRAINT "ck_visit_plans_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_visit_plans_status_between_1_and_5" CHECK (((status >= 1) AND (status <= 5)))
);
CREATE INDEX "ix_visit_plans_connection_id" ON "visit_plans" ("connection_id");
CREATE INDEX "ix_visit_plans_next_run_id" ON "visit_plans" ("next_run", "id") WHERE repeat_seconds > 0;
CREATE INDEX "ix_visit_plans_status_create_time_id" ON "visit_plans" ("status", "create_time", "id");
CREATE INDEX "ix_visit_plans_team_id_create_time_id" ON "visit_plans" ("team_id", "create_time" DESC, "id" DESC);
CREATE TABLE "visit_plan_salespersons" (
    "id" text PRIMARY KEY,
    "create_time" timestamp with time zone NOT NULL,
    "plan_id" text NOT NULL,
    "salesperson_id" text NOT NULL,
    "name" text NOT NULL DEFAULT ''::text,
    "area" text NOT NULL DEFAULT ''::text,
    "search_text" text NOT NULL DEFAULT ''::text,
    "customers" bigint NOT NULL,
    "visits" bigint NOT NULL,
    "km" double precision NOT NULL,
    "covered" double precision NOT NULL,
    "likely_left" bigint NOT NULL,
    "problem" text NOT NULL DEFAULT ''::text,
    "need_look" boolean NOT NULL,
    "detail" jsonb NOT NULL DEFAULT '{}'::jsonb,
    "work_days" bigint NOT NULL DEFAULT 0,
    "days_off" jsonb NOT NULL DEFAULT '[]'::jsonb,
    CONSTRAINT "fk_visit_plan_salespersons_plan_id" FOREIGN KEY ("plan_id") REFERENCES "visit_plans" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_visit_plan_salespersons_customers_0_and_visits_0_an_fac7ec73" CHECK (((customers >= 0) AND (visits >= 0) AND (likely_left >= 0)))
);
CREATE INDEX "ix_visit_plan_salespersons_plan_id_area_name" ON "visit_plan_salespersons" ("plan_id", "area", "name");
CREATE UNIQUE INDEX "uq_visit_plan_salespersons_plan_id_salesperson_id" ON "visit_plan_salespersons" ("plan_id", "salesperson_id");
CREATE TABLE "webhooks" (
    "id" text PRIMARY KEY,
    "name" text NOT NULL,
    "url" text NOT NULL,
    "secret" text NOT NULL,
    "events" text[] NOT NULL DEFAULT '{}'::text[],
    "enabled" boolean NOT NULL DEFAULT true,
    "create_time" timestamp with time zone NOT NULL,
    "team_id" text,
    CONSTRAINT "fk_webhooks_team_id" FOREIGN KEY ("team_id") REFERENCES "teams" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_webhooks_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT "ck_webhooks_length_url_between_1_and_2048" CHECK (((length(url) >= 1) AND (length(url) <= 2048))),
    CONSTRAINT "ck_webhooks_secret" CHECK ((secret <> ''::text))
);
CREATE INDEX "ix_webhooks_team_id_create_time_id" ON "webhooks" ("team_id", "create_time", "id");
CREATE TABLE "deliveries" (
    "id" text PRIMARY KEY,
    "webhook_id" text NOT NULL,
    "event_id" text NOT NULL,
    "event_type" text NOT NULL,
    "payload" text NOT NULL,
    "status" integer NOT NULL,
    "attempts" bigint NOT NULL DEFAULT 0,
    "response_code" bigint NOT NULL DEFAULT 0,
    "error" text NOT NULL DEFAULT ''::text,
    "create_time" timestamp with time zone NOT NULL,
    "last_attempt" timestamp with time zone,
    "next_attempt" timestamp with time zone,
    CONSTRAINT "fk_deliveries_webhook_id" FOREIGN KEY ("webhook_id") REFERENCES "webhooks" ("id") ON DELETE CASCADE,
    CONSTRAINT "ck_deliveries_status_between_1_and_3" CHECK (((status >= 1) AND (status <= 3)))
);
CREATE INDEX "ix_deliveries_create_time" ON "deliveries" USING brin ("create_time");
CREATE INDEX "ix_deliveries_next_attempt_id" ON "deliveries" ("next_attempt", "id") WHERE status = 1;
CREATE INDEX "ix_deliveries_webhook_id_id" ON "deliveries" ("webhook_id", "id" DESC);
CREATE TABLE "workers" (
    "id" text PRIMARY KEY,
    "name" text NOT NULL,
    "token_hash" text NOT NULL,
    "created_by" text NOT NULL,
    "create_time" timestamp with time zone NOT NULL,
    "last_seen" timestamp with time zone,
    "public_key" bytea,
    "last_address" text NOT NULL DEFAULT ''::text,
    "tasks" text NOT NULL DEFAULT ''::text,
    "read_data" boolean NOT NULL DEFAULT false,
    CONSTRAINT "ck_workers_length_name_between_1_and_100" CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);
CREATE UNIQUE INDEX "uq_workers_token_hash" ON "workers" ("token_hash");
CREATE TABLE "worker_samples" (
    "worker_id" text NOT NULL,
    "time" timestamp with time zone NOT NULL,
    "cpu_percent" double precision NOT NULL,
    "memory_used" bigint NOT NULL,
    "memory_total" bigint NOT NULL,
    "disk_used" bigint NOT NULL,
    "disk_total" bigint NOT NULL,
    "busy" bigint NOT NULL,
    "capacity" bigint NOT NULL,
    PRIMARY KEY ("worker_id", "time"),
    CONSTRAINT "fk_worker_samples_worker_id" FOREIGN KEY ("worker_id") REFERENCES "workers" ("id") ON DELETE CASCADE
);
CREATE INDEX "ix_worker_samples_time" ON "worker_samples" USING brin ("time");
