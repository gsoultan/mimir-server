--
-- PostgreSQL database dump
--


-- Dumped from database version 16.16 (Ubuntu 16.16-0ubuntu0.24.04.1)
-- Dumped by pg_dump version 16.16 (Ubuntu 16.16-0ubuntu0.24.04.1)

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: answer_days; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.answer_days (
    model_id text NOT NULL,
    day timestamp with time zone NOT NULL,
    answers bigint DEFAULT 0 NOT NULL,
    feedback bigint DEFAULT 0 NOT NULL,
    correct bigint DEFAULT 0 NOT NULL,
    CONSTRAINT ck_answer_days_answers_0_and_feedback_0_and_correct_0 CHECK (((answers >= 0) AND (feedback >= 0) AND (correct >= 0)))
);


--
-- Name: answers; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.answers (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    model_id text NOT NULL,
    version_id text DEFAULT ''::text NOT NULL,
    label text DEFAULT ''::text NOT NULL,
    value double precision DEFAULT 0 NOT NULL,
    confidence double precision DEFAULT 0 NOT NULL,
    fields jsonb DEFAULT '{}'::jsonb NOT NULL,
    feedback_time timestamp with time zone,
    truth_label text DEFAULT ''::text NOT NULL,
    truth_value double precision DEFAULT 0 NOT NULL,
    correct boolean DEFAULT false NOT NULL,
    shadow_of text DEFAULT ''::text NOT NULL,
    agrees boolean DEFAULT false NOT NULL,
    CONSTRAINT ck_answers_length_label_200 CHECK ((length(label) <= 200)),
    CONSTRAINT ck_answers_length_truth_label_200 CHECK ((length(truth_label) <= 200))
);


--
-- Name: api_key_models; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.api_key_models (
    key_id text NOT NULL,
    model_id text NOT NULL
);


--
-- Name: api_keys; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.api_keys (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    user_id text NOT NULL,
    prefix text NOT NULL,
    secret_hash text NOT NULL,
    role integer NOT NULL,
    all_models boolean NOT NULL,
    last_used timestamp with time zone,
    CONSTRAINT ck_api_keys_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_api_keys_role_between_1_and_4 CHECK (((role >= 1) AND (role <= 4)))
);


--
-- Name: architectures; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.architectures (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    title text NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    input text NOT NULL,
    output text NOT NULL,
    items integer DEFAULT 0 NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_architectures_input_in_table_image_tensor CHECK ((input = ANY (ARRAY['table'::text, 'image'::text, 'tensor'::text]))),
    CONSTRAINT ck_architectures_items_between_0_and_100 CHECK (((items >= 0) AND (items <= 100))),
    CONSTRAINT ck_architectures_length_description_500 CHECK ((length(description) <= 500)),
    CONSTRAINT ck_architectures_length_title_between_1_and_100 CHECK (((length(title) >= 1) AND (length(title) <= 100))),
    CONSTRAINT ck_architectures_name_a_z0_9_a_z0_9_0_39 CHECK ((name ~ '^[a-z0-9][a-z0-9-]{0,39}$'::text)),
    CONSTRAINT ck_architectures_output_in_class_number_ranked CHECK ((output = ANY (ARRAY['class'::text, 'number'::text, 'ranked'::text])))
);


--
-- Name: audit_events; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.audit_events (
    id text NOT NULL,
    "time" timestamp with time zone NOT NULL,
    actor text NOT NULL,
    action text NOT NULL,
    target text DEFAULT ''::text NOT NULL,
    detail text DEFAULT ''::text NOT NULL,
    team_id text
);


--
-- Name: benchmark_scores; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.benchmark_scores (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    benchmark_id text NOT NULL,
    model_id text NOT NULL,
    weights_sha text DEFAULT ''::text NOT NULL,
    status integer NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    report jsonb DEFAULT '{}'::jsonb NOT NULL,
    headline double precision DEFAULT 0 NOT NULL,
    scored_at timestamp with time zone,
    CONSTRAINT ck_benchmark_scores_status_between_1_and_5 CHECK (((status >= 1) AND (status <= 5)))
);


--
-- Name: benchmarks; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.benchmarks (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    description text DEFAULT ''::text NOT NULL,
    dataset_id text NOT NULL,
    target text NOT NULL,
    kind text NOT NULL,
    rows bigint NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_benchmarks_kind_in_class_number_ranked CHECK ((kind = ANY (ARRAY['class'::text, 'number'::text, 'ranked'::text]))),
    CONSTRAINT ck_benchmarks_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_benchmarks_rows_1 CHECK ((rows >= 1))
);


--
-- Name: collections; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.collections (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    embedding_model_id text NOT NULL,
    language_model_id text DEFAULT ''::text NOT NULL,
    rerank_model_id text DEFAULT ''::text NOT NULL,
    instructions text DEFAULT ''::text NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    kind text DEFAULT 'documents'::text NOT NULL,
    speech_model_id text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_collections_kind_in_documents_photos CHECK ((kind = ANY (ARRAY['documents'::text, 'photos'::text]))),
    CONSTRAINT ck_collections_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);


--
-- Name: connections; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.connections (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    kind text NOT NULL,
    settings jsonb DEFAULT '{}'::jsonb NOT NULL,
    secret text DEFAULT ''::text NOT NULL,
    check_time timestamp with time zone,
    check_ok boolean DEFAULT false NOT NULL,
    check_message text DEFAULT ''::text NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_connections_kind_in_postgres_mysql_sqlite_s3_r2_other_webapi CHECK ((kind = ANY (ARRAY['postgres'::text, 'mysql'::text, 'sqlite'::text, 's3'::text, 'r2'::text, 'other'::text, 'webapi'::text]))),
    CONSTRAINT ck_connections_length_check_message_1000 CHECK ((length(check_message) <= 1000)),
    CONSTRAINT ck_connections_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);


--
-- Name: data_checks; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.data_checks (
    model_id text NOT NULL,
    version_id text DEFAULT ''::text NOT NULL,
    baseline jsonb DEFAULT '[]'::jsonb NOT NULL,
    check_time timestamp with time zone NOT NULL,
    questions bigint DEFAULT 0 NOT NULL,
    changes jsonb DEFAULT '[]'::jsonb NOT NULL,
    alert_time timestamp with time zone,
    alert_columns text[] DEFAULT '{}'::text[] NOT NULL,
    CONSTRAINT ck_data_checks_questions_0 CHECK ((questions >= 0))
);


--
-- Name: datasets; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.datasets (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    kind integer NOT NULL,
    rows bigint NOT NULL,
    features text[] DEFAULT '{}'::text[] NOT NULL,
    labels text[] DEFAULT '{}'::text[] NOT NULL,
    input_shape bigint[] DEFAULT '{}'::bigint[] NOT NULL,
    target text DEFAULT ''::text NOT NULL,
    size_bytes bigint DEFAULT 0 NOT NULL,
    driver text DEFAULT ''::text NOT NULL,
    dsn text DEFAULT ''::text NOT NULL,
    connection_id text DEFAULT ''::text NOT NULL,
    source_query text DEFAULT ''::text NOT NULL,
    refresh_time timestamp with time zone,
    columns jsonb DEFAULT '[]'::jsonb NOT NULL,
    number_target boolean DEFAULT false NOT NULL,
    skipped bigint DEFAULT 0 NOT NULL,
    made_from text DEFAULT ''::text NOT NULL,
    version_of text DEFAULT ''::text NOT NULL,
    forecast_id text DEFAULT ''::text NOT NULL,
    sample jsonb DEFAULT '{}'::jsonb NOT NULL,
    fixes jsonb DEFAULT '[]'::jsonb NOT NULL,
    CONSTRAINT ck_datasets_kind_between_1_and_7 CHECK (((kind >= 1) AND (kind <= 7))),
    CONSTRAINT ck_datasets_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);


--
-- Name: deliveries; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.deliveries (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    webhook_id text NOT NULL,
    event_id text NOT NULL,
    event_type text NOT NULL,
    payload text NOT NULL,
    status integer NOT NULL,
    attempts bigint DEFAULT 0 NOT NULL,
    response_code bigint DEFAULT 0 NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    last_attempt timestamp with time zone,
    next_attempt timestamp with time zone,
    CONSTRAINT ck_deliveries_status_between_1_and_3 CHECK (((status >= 1) AND (status <= 3)))
);


--
-- Name: documents; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.documents (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    collection_id text NOT NULL,
    kind text NOT NULL,
    bytes bigint DEFAULT 0 NOT NULL,
    status integer NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    passages bigint DEFAULT 0 NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    end_time timestamp with time zone,
    CONSTRAINT ck_documents_bytes_0_and_passages_0 CHECK (((bytes >= 0) AND (passages >= 0))),
    CONSTRAINT ck_documents_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_documents_status_between_1_and_5 CHECK (((status >= 1) AND (status <= 5)))
);


--
-- Name: example_files; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.example_files (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    model_id text NOT NULL,
    dataset_id text NOT NULL,
    job_id text DEFAULT ''::text NOT NULL,
    file_name text DEFAULT ''::text NOT NULL,
    sha256 text NOT NULL,
    use integer NOT NULL,
    rows bigint NOT NULL,
    added_rows bigint NOT NULL,
    duplicates bigint DEFAULT 0 NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_example_files_length_file_name_255 CHECK ((length(file_name) <= 255)),
    CONSTRAINT ck_example_files_length_sha256_64 CHECK ((length(sha256) = 64)),
    CONSTRAINT ck_example_files_rows_0_and_added_rows_0_and_duplicates_0 CHECK (((rows >= 0) AND (added_rows >= 0) AND (duplicates >= 0))),
    CONSTRAINT ck_example_files_use_between_1_and_2 CHECK (((use >= 1) AND (use <= 2)))
);


--
-- Name: known_answers; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.known_answers (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    model_id text NOT NULL,
    match jsonb DEFAULT '{}'::jsonb NOT NULL,
    label text DEFAULT ''::text NOT NULL,
    value double precision DEFAULT 0 NOT NULL,
    note text DEFAULT ''::text NOT NULL,
    hits bigint DEFAULT 0 NOT NULL,
    last_hit_time timestamp with time zone,
    created_by text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_known_answers_hits_0 CHECK ((hits >= 0)),
    CONSTRAINT ck_known_answers_length_label_200 CHECK ((length(label) <= 200)),
    CONSTRAINT ck_known_answers_length_note_500 CHECK ((length(note) <= 500))
);


--
-- Name: model_versions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.model_versions (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    model_id text NOT NULL,
    number integer NOT NULL,
    source integer NOT NULL,
    size_bytes bigint NOT NULL,
    sha256 text NOT NULL,
    input_shape bigint[] DEFAULT '{}'::bigint[] NOT NULL,
    labels text[] DEFAULT '{}'::text[] NOT NULL,
    features text[] DEFAULT '{}'::text[] NOT NULL,
    columns jsonb DEFAULT '[]'::jsonb NOT NULL,
    job_id text DEFAULT ''::text NOT NULL,
    accuracy double precision DEFAULT 0 NOT NULL,
    note text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_model_versions_length_note_500 CHECK ((length(note) <= 500)),
    CONSTRAINT ck_model_versions_length_sha256_64 CHECK ((length(sha256) = 64)),
    CONSTRAINT ck_model_versions_number_1 CHECK ((number >= 1)),
    CONSTRAINT ck_model_versions_size_bytes_0 CHECK ((size_bytes > 0)),
    CONSTRAINT ck_model_versions_source_between_1_and_3 CHECK (((source >= 1) AND (source <= 3)))
);


--
-- Name: models; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.models (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    description text DEFAULT ''::text NOT NULL,
    architecture text NOT NULL,
    size_bytes bigint NOT NULL,
    sha256 text NOT NULL,
    update_time timestamp with time zone NOT NULL,
    input_shape bigint[] DEFAULT '{}'::bigint[] NOT NULL,
    labels text[] DEFAULT '{}'::text[] NOT NULL,
    features text[] DEFAULT '{}'::text[] NOT NULL,
    columns jsonb DEFAULT '[]'::jsonb NOT NULL,
    job_id text DEFAULT ''::text NOT NULL,
    accuracy double precision DEFAULT 0 NOT NULL,
    worker_id text DEFAULT ''::text NOT NULL,
    instructions text DEFAULT ''::text NOT NULL,
    temperature double precision DEFAULT 0.7 NOT NULL,
    max_tokens integer DEFAULT 256 NOT NULL,
    on_device boolean DEFAULT false NOT NULL,
    version_id text DEFAULT ''::text NOT NULL,
    base_model_id text DEFAULT ''::text NOT NULL,
    trial_version_id text DEFAULT ''::text NOT NULL,
    trial_share integer DEFAULT 0 NOT NULL,
    trial_shadow boolean DEFAULT false NOT NULL,
    trial_start timestamp with time zone,
    new_version_share integer DEFAULT 0 NOT NULL,
    renew_every_seconds bigint DEFAULT 0 NOT NULL,
    renew_use integer DEFAULT 0 NOT NULL,
    renew_warned_for timestamp with time zone,
    cutoff_label text DEFAULT ''::text NOT NULL,
    cutoff_percent integer DEFAULT 0 NOT NULL,
    review_below integer DEFAULT 0 NOT NULL,
    retrain_on_alert boolean DEFAULT false NOT NULL,
    CONSTRAINT ck_models_architecture CHECK ((architecture <> ''::text)),
    CONSTRAINT ck_models_cutoff_label_and_cutoff_percent_0_or_cutoff__3cf15796 CHECK ((((cutoff_label = ''::text) AND (cutoff_percent = 0)) OR ((cutoff_label <> ''::text) AND (cutoff_percent >= 1) AND (cutoff_percent <= 99)))),
    CONSTRAINT ck_models_length_description_500 CHECK ((length(description) <= 500)),
    CONSTRAINT ck_models_length_instructions_8000 CHECK ((length(instructions) <= 8000)),
    CONSTRAINT ck_models_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_models_length_sha256_64 CHECK ((length(sha256) = 64)),
    CONSTRAINT ck_models_max_tokens_1_and_max_tokens_1024 CHECK (((max_tokens >= 1) AND (max_tokens <= 1024))),
    CONSTRAINT ck_models_new_version_share_0_and_new_version_share_100 CHECK (((new_version_share >= 0) AND (new_version_share <= 100))),
    CONSTRAINT ck_models_renew_every_seconds_0_and_renew_every_second_da822642 CHECK (((renew_every_seconds >= 0) AND (renew_every_seconds <= 31622400))),
    CONSTRAINT ck_models_renew_use_between_0_and_2 CHECK (((renew_use >= 0) AND (renew_use <= 2))),
    CONSTRAINT ck_models_review_below_0_and_review_below_99 CHECK (((review_below >= 0) AND (review_below <= 99))),
    CONSTRAINT ck_models_size_bytes_0 CHECK ((size_bytes > 0)),
    CONSTRAINT ck_models_temperature_0_and_temperature_2 CHECK (((temperature >= (0)::double precision) AND (temperature <= (2)::double precision))),
    CONSTRAINT ck_models_trial_share_0_and_trial_share_100 CHECK (((trial_share >= 0) AND (trial_share <= 100)))
);


--
-- Name: passages; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.passages (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    document_id text NOT NULL,
    collection_id text NOT NULL,
    number integer NOT NULL,
    text text NOT NULL,
    vector bytea,
    start_seconds double precision DEFAULT 0 NOT NULL,
    end_seconds double precision DEFAULT 0 NOT NULL,
    search tsvector GENERATED ALWAYS AS (to_tsvector('english'::regconfig, text)) STORED NOT NULL,
    CONSTRAINT ck_passages_number_1 CHECK ((number >= 1)),
    CONSTRAINT ck_passages_start_seconds_0_and_end_seconds_start_seconds CHECK (((start_seconds >= (0)::double precision) AND (end_seconds >= start_seconds)))
);


--
-- Name: recovery_codes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.recovery_codes (
    user_id text NOT NULL,
    code_hash text NOT NULL
);


--
-- Name: scorings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.scorings (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    model_id text NOT NULL,
    dataset_id text DEFAULT ''::text NOT NULL,
    driver text DEFAULT ''::text NOT NULL,
    dsn text DEFAULT ''::text NOT NULL,
    connection_id text DEFAULT ''::text NOT NULL,
    source_query text DEFAULT ''::text NOT NULL,
    status integer NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    rows bigint DEFAULT 0 NOT NULL,
    done bigint DEFAULT 0 NOT NULL,
    failed bigint DEFAULT 0 NOT NULL,
    columns text[] DEFAULT '{}'::text[] NOT NULL,
    result_bytes bigint DEFAULT 0 NOT NULL,
    version_id text DEFAULT ''::text NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    start_time timestamp with time zone,
    end_time timestamp with time zone,
    repeat_seconds bigint DEFAULT 0 NOT NULL,
    next_run timestamp with time zone,
    runs bigint DEFAULT 0 NOT NULL,
    CONSTRAINT ck_scorings_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_scorings_rows_0_and_done_0_and_failed_0_and_repeat_seconds_0 CHECK (((rows >= 0) AND (done >= 0) AND (failed >= 0) AND (repeat_seconds >= 0))),
    CONSTRAINT ck_scorings_status_between_1_and_5 CHECK (((status >= 1) AND (status <= 5)))
);


--
-- Name: sessions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sessions (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    token_hash text NOT NULL,
    user_id text NOT NULL,
    agent_hash text NOT NULL,
    device text DEFAULT ''::text NOT NULL,
    ip text DEFAULT ''::text NOT NULL,
    pending boolean DEFAULT false NOT NULL,
    last_seen timestamp with time zone NOT NULL,
    expire_time timestamp with time zone NOT NULL
);


--
-- Name: settings; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.settings (
    key text NOT NULL,
    value text NOT NULL
);


--
-- Name: sign_in_identities; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.sign_in_identities (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    user_id text NOT NULL,
    issuer text NOT NULL,
    subject text NOT NULL,
    email text DEFAULT ''::text NOT NULL,
    last_sign_in timestamp with time zone NOT NULL,
    CONSTRAINT ck_sign_in_identities_issuer_and_subject CHECK (((issuer <> ''::text) AND (subject <> ''::text)))
);


--
-- Name: solution_pins; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.solution_pins (
    user_id text NOT NULL,
    kind text NOT NULL,
    ref text DEFAULT ''::text NOT NULL,
    "position" integer NOT NULL,
    CONSTRAINT ck_solution_pins_kind_in_own_forecast_visits_documents_ask CHECK ((kind = ANY (ARRAY['own'::text, 'forecast'::text, 'visits'::text, 'documents'::text, 'ask'::text])))
);


--
-- Name: solution_runs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.solution_runs (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    solution_id text NOT NULL,
    source text DEFAULT 'saved'::text NOT NULL,
    status integer NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    rows bigint DEFAULT 0 NOT NULL,
    done bigint DEFAULT 0 NOT NULL,
    failed bigint DEFAULT 0 NOT NULL,
    columns text[] DEFAULT '{}'::text[] NOT NULL,
    results bigint DEFAULT 0 NOT NULL,
    keys bigint DEFAULT 0 NOT NULL,
    result_bytes bigint DEFAULT 0 NOT NULL,
    notes jsonb DEFAULT '{}'::jsonb NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    start_time timestamp with time zone,
    end_time timestamp with time zone,
    CONSTRAINT ck_solution_runs_rows_0_and_done_0_and_failed_0_and_re_79429460 CHECK (((rows >= 0) AND (done >= 0) AND (failed >= 0) AND (results >= 0) AND (keys >= 0))),
    CONSTRAINT ck_solution_runs_source_in_saved_upload CHECK ((source = ANY (ARRAY['saved'::text, 'upload'::text]))),
    CONSTRAINT ck_solution_runs_status_between_1_and_5 CHECK (((status >= 1) AND (status <= 5)))
);


--
-- Name: solutions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.solutions (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    about text DEFAULT ''::text NOT NULL,
    dataset_id text DEFAULT ''::text NOT NULL,
    driver text DEFAULT ''::text NOT NULL,
    dsn text DEFAULT ''::text NOT NULL,
    connection_id text DEFAULT ''::text NOT NULL,
    source_query text DEFAULT ''::text NOT NULL,
    steps jsonb DEFAULT '{}'::jsonb NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_solutions_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);


--
-- Name: teams; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.teams (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    CONSTRAINT ck_teams_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);


--
-- Name: test_questions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.test_questions (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    model_id text NOT NULL,
    fields jsonb DEFAULT '{}'::jsonb NOT NULL,
    label text DEFAULT ''::text NOT NULL,
    value double precision DEFAULT 0 NOT NULL,
    note text DEFAULT ''::text NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_test_questions_length_label_200 CHECK ((length(label) <= 200)),
    CONSTRAINT ck_test_questions_length_note_500 CHECK ((length(note) <= 500))
);


--
-- Name: training_jobs; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.training_jobs (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    description text DEFAULT ''::text NOT NULL,
    architecture text NOT NULL,
    dataset_id text NOT NULL,
    epochs bigint NOT NULL,
    batch_size bigint NOT NULL,
    learning_rate double precision NOT NULL,
    hold_out double precision NOT NULL,
    status integer NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    epoch bigint DEFAULT 0 NOT NULL,
    step bigint DEFAULT 0 NOT NULL,
    steps_per_epoch bigint DEFAULT 0 NOT NULL,
    history jsonb DEFAULT '[]'::jsonb NOT NULL,
    model_id text DEFAULT ''::text NOT NULL,
    worker text DEFAULT ''::text NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    start_time timestamp with time zone,
    end_time timestamp with time zone,
    repeat_seconds bigint DEFAULT 0 NOT NULL,
    next_run timestamp with time zone,
    parent_id text DEFAULT ''::text NOT NULL,
    base_model_id text DEFAULT ''::text NOT NULL,
    start_from text DEFAULT ''::text NOT NULL,
    fresh boolean DEFAULT false NOT NULL,
    note text DEFAULT ''::text NOT NULL,
    run_on text DEFAULT ''::text NOT NULL,
    layers text DEFAULT ''::text NOT NULL,
    balance boolean DEFAULT false NOT NULL,
    learn_all boolean DEFAULT false NOT NULL,
    rules text DEFAULT ''::text NOT NULL,
    also text DEFAULT ''::text NOT NULL,
    groups bigint DEFAULT 0 NOT NULL,
    workers bigint DEFAULT 0 NOT NULL,
    days_off jsonb DEFAULT '[]'::jsonb NOT NULL,
    min_new_rows bigint DEFAULT 0 NOT NULL,
    trained_rows bigint DEFAULT 0 NOT NULL,
    check_time timestamp with time zone,
    check_note text DEFAULT ''::text NOT NULL,
    report jsonb DEFAULT '{}'::jsonb NOT NULL,
    study_of text DEFAULT ''::text NOT NULL,
    forecast_id text DEFAULT ''::text NOT NULL,
    CONSTRAINT ck_training_jobs_groups_0_or_groups_between_2_and_8 CHECK (((groups = 0) OR ((groups >= 2) AND (groups <= 8)))),
    CONSTRAINT ck_training_jobs_length_also_4000 CHECK ((length(also) <= 4000)),
    CONSTRAINT ck_training_jobs_length_layers_200 CHECK ((length(layers) <= 200)),
    CONSTRAINT ck_training_jobs_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_training_jobs_length_rules_4000 CHECK ((length(rules) <= 4000)),
    CONSTRAINT ck_training_jobs_min_new_rows_0 CHECK ((min_new_rows >= 0)),
    CONSTRAINT ck_training_jobs_status_between_1_and_5 CHECK (((status >= 1) AND (status <= 5))),
    CONSTRAINT ck_training_jobs_workers_between_0_and_16 CHECK (((workers >= 0) AND (workers <= 16)))
);


--
-- Name: usage; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.usage (
    month text NOT NULL,
    user_id text NOT NULL,
    key_id text DEFAULT ''::text NOT NULL,
    key_name text DEFAULT ''::text NOT NULL,
    predictions bigint DEFAULT 0 NOT NULL,
    CONSTRAINT ck_usage_length_month_7 CHECK ((length(month) = 7))
);


--
-- Name: user_models; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_models (
    user_id text NOT NULL,
    model_id text NOT NULL
);


--
-- Name: user_templates; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_templates (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    body jsonb DEFAULT '{}'::jsonb NOT NULL,
    private boolean DEFAULT false NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    update_time timestamp with time zone NOT NULL,
    CONSTRAINT ck_user_templates_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);


--
-- Name: users; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.users (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    email text NOT NULL,
    password_hash text NOT NULL,
    role integer NOT NULL,
    all_models boolean NOT NULL,
    disabled boolean DEFAULT false NOT NULL,
    last_sign_in timestamp with time zone,
    totp_secret text DEFAULT ''::text NOT NULL,
    totp_pending text DEFAULT ''::text NOT NULL,
    totp_last_step bigint DEFAULT 0 NOT NULL,
    team_id text,
    CONSTRAINT ck_users_length_email_between_3_and_254 CHECK (((length(email) >= 3) AND (length(email) <= 254))),
    CONSTRAINT ck_users_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_users_password_hash CHECK ((password_hash <> ''::text)),
    CONSTRAINT ck_users_role_between_1_and_4 CHECK (((role >= 1) AND (role <= 4)))
);


--
-- Name: visit_forecasts; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.visit_forecasts (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    driver text DEFAULT ''::text NOT NULL,
    dsn text DEFAULT ''::text NOT NULL,
    connection_id text DEFAULT ''::text NOT NULL,
    orders_query text DEFAULT ''::text NOT NULL,
    visits_query text DEFAULT ''::text NOT NULL,
    promos_query text DEFAULT ''::text NOT NULL,
    days_off_query text DEFAULT ''::text NOT NULL,
    findings jsonb DEFAULT '{}'::jsonb NOT NULL,
    chance_job_id text DEFAULT ''::text NOT NULL,
    amount_job_id text DEFAULT ''::text NOT NULL,
    chance_model_id text DEFAULT ''::text NOT NULL,
    amount_model_id text DEFAULT ''::text NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    taught_at timestamp with time zone,
    teaches bigint DEFAULT 0 NOT NULL,
    repeat_seconds bigint DEFAULT 0 NOT NULL,
    next_run timestamp with time zone,
    history_months bigint DEFAULT 0 NOT NULL,
    proof jsonb DEFAULT '{}'::jsonb NOT NULL,
    question text DEFAULT ''::text NOT NULL,
    recent_days bigint DEFAULT 0 NOT NULL,
    longer_days bigint DEFAULT 0 NOT NULL,
    average_days bigint DEFAULT 0 NOT NULL,
    ahead_days bigint DEFAULT 0 NOT NULL,
    spec jsonb DEFAULT '{}'::jsonb NOT NULL,
    CONSTRAINT ck_visit_forecasts_history_months_0 CHECK ((history_months >= 0)),
    CONSTRAINT ck_visit_forecasts_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_visit_forecasts_question_in_chance_amount CHECK ((question = ANY (ARRAY[''::text, 'chance'::text, 'amount'::text]))),
    CONSTRAINT ck_visit_forecasts_recent_days_0_and_longer_days_0_and_c6c5f6be CHECK (((recent_days >= 0) AND (longer_days >= 0) AND (average_days >= 0) AND (ahead_days >= 0))),
    CONSTRAINT ck_visit_forecasts_teaches_0_and_repeat_seconds_0 CHECK (((teaches >= 0) AND (repeat_seconds >= 0)))
);


--
-- Name: visit_plan_salespersons; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.visit_plan_salespersons (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    plan_id text NOT NULL,
    salesperson_id text NOT NULL,
    name text DEFAULT ''::text NOT NULL,
    area text DEFAULT ''::text NOT NULL,
    search_text text DEFAULT ''::text NOT NULL,
    customers bigint NOT NULL,
    visits bigint NOT NULL,
    km double precision NOT NULL,
    covered double precision NOT NULL,
    likely_left bigint NOT NULL,
    problem text DEFAULT ''::text NOT NULL,
    need_look boolean NOT NULL,
    work_days bigint DEFAULT 0 NOT NULL,
    days_off jsonb DEFAULT '[]'::jsonb NOT NULL,
    detail jsonb DEFAULT '{}'::jsonb NOT NULL,
    CONSTRAINT ck_visit_plan_salespersons_customers_0_and_visits_0_an_fac7ec73 CHECK (((customers >= 0) AND (visits >= 0) AND (likely_left >= 0)))
);


--
-- Name: visit_plans; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.visit_plans (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    model_id text DEFAULT ''::text NOT NULL,
    dataset_id text DEFAULT ''::text NOT NULL,
    driver text DEFAULT ''::text NOT NULL,
    dsn text DEFAULT ''::text NOT NULL,
    connection_id text DEFAULT ''::text NOT NULL,
    customers_query text DEFAULT ''::text NOT NULL,
    salespeople_query text DEFAULT ''::text NOT NULL,
    settings jsonb DEFAULT '{}'::jsonb NOT NULL,
    status integer NOT NULL,
    error text DEFAULT ''::text NOT NULL,
    stage text DEFAULT ''::text NOT NULL,
    done bigint DEFAULT 0 NOT NULL,
    total bigint DEFAULT 0 NOT NULL,
    start_date text DEFAULT ''::text NOT NULL,
    end_date text DEFAULT ''::text NOT NULL,
    customers bigint DEFAULT 0 NOT NULL,
    left_out bigint DEFAULT 0 NOT NULL,
    unassigned bigint DEFAULT 0 NOT NULL,
    unplaced bigint DEFAULT 0 NOT NULL,
    failed bigint DEFAULT 0 NOT NULL,
    salespeople bigint DEFAULT 0 NOT NULL,
    visits bigint DEFAULT 0 NOT NULL,
    km double precision DEFAULT 0 NOT NULL,
    covered double precision DEFAULT 0 NOT NULL,
    need_look bigint DEFAULT 0 NOT NULL,
    warnings text[] DEFAULT '{}'::text[] NOT NULL,
    areas jsonb DEFAULT '[]'::jsonb NOT NULL,
    days_off jsonb DEFAULT '[]'::jsonb NOT NULL,
    work_days bigint DEFAULT 0 NOT NULL,
    created_by text DEFAULT ''::text NOT NULL,
    start_time timestamp with time zone,
    end_time timestamp with time zone,
    repeat_seconds bigint DEFAULT 0 NOT NULL,
    schedule jsonb DEFAULT '{}'::jsonb NOT NULL,
    next_run timestamp with time zone,
    runs bigint DEFAULT 0 NOT NULL,
    CONSTRAINT ck_visit_plans_done_0_and_total_0_and_repeat_seconds_0 CHECK (((done >= 0) AND (total >= 0) AND (repeat_seconds >= 0))),
    CONSTRAINT ck_visit_plans_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_visit_plans_status_between_1_and_5 CHECK (((status >= 1) AND (status <= 5)))
);


--
-- Name: webhooks; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.webhooks (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    team_id text,
    url text NOT NULL,
    secret text NOT NULL,
    events text[] DEFAULT '{}'::text[] NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    CONSTRAINT ck_webhooks_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100))),
    CONSTRAINT ck_webhooks_length_url_between_1_and_2048 CHECK (((length(url) >= 1) AND (length(url) <= 2048))),
    CONSTRAINT ck_webhooks_secret CHECK ((secret <> ''::text))
);


--
-- Name: worker_samples; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.worker_samples (
    worker_id text NOT NULL,
    "time" timestamp with time zone NOT NULL,
    cpu_percent double precision NOT NULL,
    memory_used bigint NOT NULL,
    memory_total bigint NOT NULL,
    disk_used bigint NOT NULL,
    disk_total bigint NOT NULL,
    busy bigint NOT NULL,
    capacity bigint NOT NULL
);


--
-- Name: workers; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.workers (
    id text NOT NULL,
    create_time timestamp with time zone NOT NULL,
    name text NOT NULL,
    token_hash text NOT NULL,
    created_by text NOT NULL,
    last_seen timestamp with time zone,
    public_key bytea,
    last_address text DEFAULT ''::text NOT NULL,
    tasks text DEFAULT ''::text NOT NULL,
    read_data boolean DEFAULT false NOT NULL,
    CONSTRAINT ck_workers_length_name_between_1_and_100 CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);


--
-- Name: answer_days answer_days_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.answer_days
    ADD CONSTRAINT answer_days_pkey PRIMARY KEY (model_id, day);


--
-- Name: answers answers_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.answers
    ADD CONSTRAINT answers_pkey PRIMARY KEY (id);


--
-- Name: api_key_models api_key_models_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.api_key_models
    ADD CONSTRAINT api_key_models_pkey PRIMARY KEY (key_id, model_id);


--
-- Name: api_keys api_keys_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.api_keys
    ADD CONSTRAINT api_keys_pkey PRIMARY KEY (id);


--
-- Name: architectures architectures_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.architectures
    ADD CONSTRAINT architectures_pkey PRIMARY KEY (id);


--
-- Name: audit_events audit_events_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.audit_events
    ADD CONSTRAINT audit_events_pkey PRIMARY KEY (id);


--
-- Name: benchmark_scores benchmark_scores_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.benchmark_scores
    ADD CONSTRAINT benchmark_scores_pkey PRIMARY KEY (id);


--
-- Name: benchmarks benchmarks_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.benchmarks
    ADD CONSTRAINT benchmarks_pkey PRIMARY KEY (id);


--
-- Name: collections collections_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.collections
    ADD CONSTRAINT collections_pkey PRIMARY KEY (id);


--
-- Name: connections connections_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.connections
    ADD CONSTRAINT connections_pkey PRIMARY KEY (id);


--
-- Name: data_checks data_checks_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.data_checks
    ADD CONSTRAINT data_checks_pkey PRIMARY KEY (model_id);


--
-- Name: datasets datasets_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.datasets
    ADD CONSTRAINT datasets_pkey PRIMARY KEY (id);


--
-- Name: deliveries deliveries_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.deliveries
    ADD CONSTRAINT deliveries_pkey PRIMARY KEY (id);


--
-- Name: documents documents_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.documents
    ADD CONSTRAINT documents_pkey PRIMARY KEY (id);


--
-- Name: example_files example_files_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.example_files
    ADD CONSTRAINT example_files_pkey PRIMARY KEY (id);


--
-- Name: known_answers known_answers_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.known_answers
    ADD CONSTRAINT known_answers_pkey PRIMARY KEY (id);


--
-- Name: model_versions model_versions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.model_versions
    ADD CONSTRAINT model_versions_pkey PRIMARY KEY (id);


--
-- Name: models models_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.models
    ADD CONSTRAINT models_pkey PRIMARY KEY (id);


--
-- Name: passages passages_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.passages
    ADD CONSTRAINT passages_pkey PRIMARY KEY (id);


--
-- Name: recovery_codes recovery_codes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.recovery_codes
    ADD CONSTRAINT recovery_codes_pkey PRIMARY KEY (user_id, code_hash);


--
-- Name: scorings scorings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.scorings
    ADD CONSTRAINT scorings_pkey PRIMARY KEY (id);


--
-- Name: sessions sessions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sessions
    ADD CONSTRAINT sessions_pkey PRIMARY KEY (id);


--
-- Name: settings settings_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.settings
    ADD CONSTRAINT settings_pkey PRIMARY KEY (key);


--
-- Name: sign_in_identities sign_in_identities_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sign_in_identities
    ADD CONSTRAINT sign_in_identities_pkey PRIMARY KEY (id);


--
-- Name: solution_pins solution_pins_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.solution_pins
    ADD CONSTRAINT solution_pins_pkey PRIMARY KEY (user_id, kind, ref);


--
-- Name: solution_runs solution_runs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.solution_runs
    ADD CONSTRAINT solution_runs_pkey PRIMARY KEY (id);


--
-- Name: solutions solutions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.solutions
    ADD CONSTRAINT solutions_pkey PRIMARY KEY (id);


--
-- Name: teams teams_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.teams
    ADD CONSTRAINT teams_pkey PRIMARY KEY (id);


--
-- Name: test_questions test_questions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.test_questions
    ADD CONSTRAINT test_questions_pkey PRIMARY KEY (id);


--
-- Name: training_jobs training_jobs_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.training_jobs
    ADD CONSTRAINT training_jobs_pkey PRIMARY KEY (id);


--
-- Name: api_keys uq_api_keys_secret_hash; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.api_keys
    ADD CONSTRAINT uq_api_keys_secret_hash UNIQUE (secret_hash);


--
-- Name: architectures uq_architectures_name; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.architectures
    ADD CONSTRAINT uq_architectures_name UNIQUE (name);


--
-- Name: benchmark_scores uq_benchmark_scores_benchmark_id_model_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.benchmark_scores
    ADD CONSTRAINT uq_benchmark_scores_benchmark_id_model_id UNIQUE (benchmark_id, model_id);


--
-- Name: connections uq_connections_team_id_name; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.connections
    ADD CONSTRAINT uq_connections_team_id_name UNIQUE (team_id, name);


--
-- Name: sessions uq_sessions_token_hash; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sessions
    ADD CONSTRAINT uq_sessions_token_hash UNIQUE (token_hash);


--
-- Name: sign_in_identities uq_sign_in_identities_issuer_subject; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sign_in_identities
    ADD CONSTRAINT uq_sign_in_identities_issuer_subject UNIQUE (issuer, subject);


--
-- Name: teams uq_teams_name; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.teams
    ADD CONSTRAINT uq_teams_name UNIQUE (name);


--
-- Name: user_templates uq_user_templates_team_id_name; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_templates
    ADD CONSTRAINT uq_user_templates_team_id_name UNIQUE (team_id, name);


--
-- Name: users uq_users_email; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT uq_users_email UNIQUE (email);


--
-- Name: visit_plan_salespersons uq_visit_plan_salespersons_plan_id_salesperson_id; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.visit_plan_salespersons
    ADD CONSTRAINT uq_visit_plan_salespersons_plan_id_salesperson_id UNIQUE (plan_id, salesperson_id);


--
-- Name: workers uq_workers_token_hash; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.workers
    ADD CONSTRAINT uq_workers_token_hash UNIQUE (token_hash);


--
-- Name: usage usage_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.usage
    ADD CONSTRAINT usage_pkey PRIMARY KEY (month, user_id, key_id);


--
-- Name: user_models user_models_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_models
    ADD CONSTRAINT user_models_pkey PRIMARY KEY (user_id, model_id);


--
-- Name: user_templates user_templates_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_templates
    ADD CONSTRAINT user_templates_pkey PRIMARY KEY (id);


--
-- Name: users users_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT users_pkey PRIMARY KEY (id);


--
-- Name: visit_forecasts visit_forecasts_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.visit_forecasts
    ADD CONSTRAINT visit_forecasts_pkey PRIMARY KEY (id);


--
-- Name: visit_plan_salespersons visit_plan_salespersons_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.visit_plan_salespersons
    ADD CONSTRAINT visit_plan_salespersons_pkey PRIMARY KEY (id);


--
-- Name: visit_plans visit_plans_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.visit_plans
    ADD CONSTRAINT visit_plans_pkey PRIMARY KEY (id);


--
-- Name: webhooks webhooks_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.webhooks
    ADD CONSTRAINT webhooks_pkey PRIMARY KEY (id);


--
-- Name: worker_samples worker_samples_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.worker_samples
    ADD CONSTRAINT worker_samples_pkey PRIMARY KEY (worker_id, "time");


--
-- Name: workers workers_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.workers
    ADD CONSTRAINT workers_pkey PRIMARY KEY (id);


--
-- Name: ix_answer_days_day; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_answer_days_day ON public.answer_days USING btree (day);


--
-- Name: ix_answers_create_time; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_answers_create_time ON public.answers USING brin (create_time);


--
-- Name: ix_answers_model_id_create_time; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_answers_model_id_create_time ON public.answers USING btree (model_id, create_time DESC);


--
-- Name: ix_answers_shadow_of; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_answers_shadow_of ON public.answers USING btree (shadow_of) WHERE (shadow_of <> ''::text);


--
-- Name: ix_api_key_models_model_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_api_key_models_model_id ON public.api_key_models USING btree (model_id);


--
-- Name: ix_api_keys_user_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_api_keys_user_id_create_time_id ON public.api_keys USING btree (user_id, create_time DESC, id DESC);


--
-- Name: ix_audit_events_target_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_audit_events_target_time_id ON public.audit_events USING btree (target, "time" DESC, id DESC);


--
-- Name: ix_audit_events_team_id_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_audit_events_team_id_id ON public.audit_events USING btree (team_id, id DESC);


--
-- Name: ix_audit_events_time; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_audit_events_time ON public.audit_events USING brin ("time");


--
-- Name: ix_benchmark_scores_model_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_benchmark_scores_model_id ON public.benchmark_scores USING btree (model_id);


--
-- Name: ix_benchmarks_dataset_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_benchmarks_dataset_id ON public.benchmarks USING btree (dataset_id);


--
-- Name: ix_benchmarks_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_benchmarks_team_id_create_time_id ON public.benchmarks USING btree (team_id, create_time DESC, id DESC);


--
-- Name: ix_collections_embedding_model_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_collections_embedding_model_id ON public.collections USING btree (embedding_model_id);


--
-- Name: ix_collections_team_id_name_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_collections_team_id_name_id ON public.collections USING btree (team_id, name, id);


--
-- Name: ix_datasets_connection_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_datasets_connection_id ON public.datasets USING btree (connection_id);


--
-- Name: ix_datasets_forecast_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_datasets_forecast_id ON public.datasets USING btree (forecast_id);


--
-- Name: ix_datasets_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_datasets_team_id_create_time_id ON public.datasets USING btree (team_id, create_time DESC, id DESC);


--
-- Name: ix_datasets_version_of; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_datasets_version_of ON public.datasets USING btree (version_of);


--
-- Name: ix_deliveries_create_time; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_deliveries_create_time ON public.deliveries USING brin (create_time);


--
-- Name: ix_deliveries_next_attempt_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_deliveries_next_attempt_id ON public.deliveries USING btree (next_attempt, id) WHERE (status = 1);


--
-- Name: ix_deliveries_webhook_id_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_deliveries_webhook_id_id ON public.deliveries USING btree (webhook_id, id DESC);


--
-- Name: ix_documents_collection_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_documents_collection_id_create_time_id ON public.documents USING btree (collection_id, create_time DESC, id DESC);


--
-- Name: ix_documents_status_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_documents_status_create_time_id ON public.documents USING btree (status, create_time, id);


--
-- Name: ix_documents_team_id_collection_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_documents_team_id_collection_id ON public.documents USING btree (team_id, collection_id);


--
-- Name: ix_example_files_model_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_example_files_model_id_create_time_id ON public.example_files USING btree (model_id, create_time DESC, id DESC);


--
-- Name: ix_known_answers_model_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_known_answers_model_id_create_time_id ON public.known_answers USING btree (model_id, create_time, id);


--
-- Name: ix_model_versions_model_id_number; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX ix_model_versions_model_id_number ON public.model_versions USING btree (model_id, number);


--
-- Name: ix_models_base_model_id_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_models_base_model_id_id ON public.models USING btree (base_model_id, id) WHERE (base_model_id <> ''::text);


--
-- Name: ix_models_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_models_team_id_create_time_id ON public.models USING btree (team_id, create_time DESC, id DESC);


--
-- Name: ix_models_worker_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_models_worker_id ON public.models USING btree (worker_id);


--
-- Name: ix_passages_collection_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_passages_collection_id ON public.passages USING btree (collection_id);


--
-- Name: ix_passages_document_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_passages_document_id ON public.passages USING btree (document_id);


--
-- Name: ix_passages_search; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_passages_search ON public.passages USING gin (search);


--
-- Name: ix_scorings_connection_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_scorings_connection_id ON public.scorings USING btree (connection_id);


--
-- Name: ix_scorings_model_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_scorings_model_id ON public.scorings USING btree (model_id);


--
-- Name: ix_scorings_next_run_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_scorings_next_run_id ON public.scorings USING btree (next_run, id) WHERE (repeat_seconds > 0);


--
-- Name: ix_scorings_status_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_scorings_status_create_time_id ON public.scorings USING btree (status, create_time, id);


--
-- Name: ix_scorings_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_scorings_team_id_create_time_id ON public.scorings USING btree (team_id, create_time DESC, id DESC);


--
-- Name: ix_sessions_expire_time; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_sessions_expire_time ON public.sessions USING btree (expire_time);


--
-- Name: ix_sessions_user_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_sessions_user_id ON public.sessions USING btree (user_id);


--
-- Name: ix_sign_in_identities_user_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_sign_in_identities_user_id ON public.sign_in_identities USING btree (user_id);


--
-- Name: ix_solution_runs_solution_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_solution_runs_solution_id_create_time_id ON public.solution_runs USING btree (solution_id, create_time DESC, id DESC);


--
-- Name: ix_solution_runs_status_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_solution_runs_status_create_time_id ON public.solution_runs USING btree (status, create_time, id);


--
-- Name: ix_solutions_connection_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_solutions_connection_id ON public.solutions USING btree (connection_id);


--
-- Name: ix_solutions_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_solutions_team_id_create_time_id ON public.solutions USING btree (team_id, create_time DESC, id DESC);


--
-- Name: ix_test_questions_model_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_test_questions_model_id_create_time_id ON public.test_questions USING btree (model_id, create_time, id);


--
-- Name: ix_training_jobs_dataset_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_training_jobs_dataset_id ON public.training_jobs USING btree (dataset_id);


--
-- Name: ix_training_jobs_next_run_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_training_jobs_next_run_id ON public.training_jobs USING btree (next_run, id) WHERE (repeat_seconds > 0);


--
-- Name: ix_training_jobs_run_on; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_training_jobs_run_on ON public.training_jobs USING btree (run_on);


--
-- Name: ix_training_jobs_status_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_training_jobs_status_create_time_id ON public.training_jobs USING btree (status, create_time, id);


--
-- Name: ix_training_jobs_study_of_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_training_jobs_study_of_create_time_id ON public.training_jobs USING btree (study_of, create_time DESC, id DESC) WHERE (study_of <> ''::text);


--
-- Name: ix_training_jobs_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_training_jobs_team_id_create_time_id ON public.training_jobs USING btree (team_id, create_time DESC, id DESC);


--
-- Name: ix_training_jobs_worker; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_training_jobs_worker ON public.training_jobs USING btree (worker);


--
-- Name: ix_usage_user_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_usage_user_id ON public.usage USING btree (user_id);


--
-- Name: ix_user_models_model_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_user_models_model_id ON public.user_models USING btree (model_id);


--
-- Name: ix_users_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_users_team_id_create_time_id ON public.users USING btree (team_id, create_time, id);


--
-- Name: ix_visit_forecasts_connection_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_visit_forecasts_connection_id ON public.visit_forecasts USING btree (connection_id);


--
-- Name: ix_visit_forecasts_next_run_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_visit_forecasts_next_run_id ON public.visit_forecasts USING btree (next_run, id) WHERE (repeat_seconds > 0);


--
-- Name: ix_visit_forecasts_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_visit_forecasts_team_id_create_time_id ON public.visit_forecasts USING btree (team_id, create_time DESC, id DESC);


--
-- Name: ix_visit_plan_salespersons_plan_id_area_name; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_visit_plan_salespersons_plan_id_area_name ON public.visit_plan_salespersons USING btree (plan_id, area, name);


--
-- Name: ix_visit_plans_connection_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_visit_plans_connection_id ON public.visit_plans USING btree (connection_id);


--
-- Name: ix_visit_plans_next_run_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_visit_plans_next_run_id ON public.visit_plans USING btree (next_run, id) WHERE (repeat_seconds > 0);


--
-- Name: ix_visit_plans_status_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_visit_plans_status_create_time_id ON public.visit_plans USING btree (status, create_time, id);


--
-- Name: ix_visit_plans_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_visit_plans_team_id_create_time_id ON public.visit_plans USING btree (team_id, create_time DESC, id DESC);


--
-- Name: ix_webhooks_team_id_create_time_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_webhooks_team_id_create_time_id ON public.webhooks USING btree (team_id, create_time, id);


--
-- Name: ix_worker_samples_time; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX ix_worker_samples_time ON public.worker_samples USING brin ("time");


--
-- Name: answer_days fk_answer_days_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.answer_days
    ADD CONSTRAINT fk_answer_days_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: answers fk_answers_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.answers
    ADD CONSTRAINT fk_answers_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: api_key_models fk_api_key_models_key_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.api_key_models
    ADD CONSTRAINT fk_api_key_models_key_id FOREIGN KEY (key_id) REFERENCES public.api_keys(id) ON DELETE CASCADE;


--
-- Name: api_key_models fk_api_key_models_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.api_key_models
    ADD CONSTRAINT fk_api_key_models_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: api_keys fk_api_keys_user_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.api_keys
    ADD CONSTRAINT fk_api_keys_user_id FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: audit_events fk_audit_events_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.audit_events
    ADD CONSTRAINT fk_audit_events_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id) ON DELETE SET NULL;


--
-- Name: benchmark_scores fk_benchmark_scores_benchmark_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.benchmark_scores
    ADD CONSTRAINT fk_benchmark_scores_benchmark_id FOREIGN KEY (benchmark_id) REFERENCES public.benchmarks(id) ON DELETE CASCADE;


--
-- Name: benchmark_scores fk_benchmark_scores_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.benchmark_scores
    ADD CONSTRAINT fk_benchmark_scores_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: benchmarks fk_benchmarks_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.benchmarks
    ADD CONSTRAINT fk_benchmarks_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: collections fk_collections_embedding_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.collections
    ADD CONSTRAINT fk_collections_embedding_model_id FOREIGN KEY (embedding_model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: collections fk_collections_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.collections
    ADD CONSTRAINT fk_collections_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: connections fk_connections_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.connections
    ADD CONSTRAINT fk_connections_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id) ON DELETE CASCADE;


--
-- Name: data_checks fk_data_checks_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.data_checks
    ADD CONSTRAINT fk_data_checks_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: datasets fk_datasets_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.datasets
    ADD CONSTRAINT fk_datasets_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: deliveries fk_deliveries_webhook_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.deliveries
    ADD CONSTRAINT fk_deliveries_webhook_id FOREIGN KEY (webhook_id) REFERENCES public.webhooks(id) ON DELETE CASCADE;


--
-- Name: documents fk_documents_collection_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.documents
    ADD CONSTRAINT fk_documents_collection_id FOREIGN KEY (collection_id) REFERENCES public.collections(id) ON DELETE CASCADE;


--
-- Name: documents fk_documents_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.documents
    ADD CONSTRAINT fk_documents_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: example_files fk_example_files_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.example_files
    ADD CONSTRAINT fk_example_files_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: known_answers fk_known_answers_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.known_answers
    ADD CONSTRAINT fk_known_answers_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: model_versions fk_model_versions_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.model_versions
    ADD CONSTRAINT fk_model_versions_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: models fk_models_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.models
    ADD CONSTRAINT fk_models_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: passages fk_passages_collection_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.passages
    ADD CONSTRAINT fk_passages_collection_id FOREIGN KEY (collection_id) REFERENCES public.collections(id) ON DELETE CASCADE;


--
-- Name: passages fk_passages_document_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.passages
    ADD CONSTRAINT fk_passages_document_id FOREIGN KEY (document_id) REFERENCES public.documents(id) ON DELETE CASCADE;


--
-- Name: recovery_codes fk_recovery_codes_user_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.recovery_codes
    ADD CONSTRAINT fk_recovery_codes_user_id FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: scorings fk_scorings_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.scorings
    ADD CONSTRAINT fk_scorings_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: scorings fk_scorings_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.scorings
    ADD CONSTRAINT fk_scorings_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: sessions fk_sessions_user_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sessions
    ADD CONSTRAINT fk_sessions_user_id FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: sign_in_identities fk_sign_in_identities_user_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.sign_in_identities
    ADD CONSTRAINT fk_sign_in_identities_user_id FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: solution_pins fk_solution_pins_user_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.solution_pins
    ADD CONSTRAINT fk_solution_pins_user_id FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: solution_runs fk_solution_runs_solution_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.solution_runs
    ADD CONSTRAINT fk_solution_runs_solution_id FOREIGN KEY (solution_id) REFERENCES public.solutions(id) ON DELETE CASCADE;


--
-- Name: solutions fk_solutions_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.solutions
    ADD CONSTRAINT fk_solutions_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: test_questions fk_test_questions_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.test_questions
    ADD CONSTRAINT fk_test_questions_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: training_jobs fk_training_jobs_dataset_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.training_jobs
    ADD CONSTRAINT fk_training_jobs_dataset_id FOREIGN KEY (dataset_id) REFERENCES public.datasets(id) ON DELETE RESTRICT;


--
-- Name: training_jobs fk_training_jobs_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.training_jobs
    ADD CONSTRAINT fk_training_jobs_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: usage fk_usage_user_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.usage
    ADD CONSTRAINT fk_usage_user_id FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: user_models fk_user_models_model_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_models
    ADD CONSTRAINT fk_user_models_model_id FOREIGN KEY (model_id) REFERENCES public.models(id) ON DELETE CASCADE;


--
-- Name: user_models fk_user_models_user_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_models
    ADD CONSTRAINT fk_user_models_user_id FOREIGN KEY (user_id) REFERENCES public.users(id) ON DELETE CASCADE;


--
-- Name: user_templates fk_user_templates_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_templates
    ADD CONSTRAINT fk_user_templates_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id) ON DELETE CASCADE;


--
-- Name: users fk_users_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.users
    ADD CONSTRAINT fk_users_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: visit_forecasts fk_visit_forecasts_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.visit_forecasts
    ADD CONSTRAINT fk_visit_forecasts_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: visit_plan_salespersons fk_visit_plan_salespersons_plan_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.visit_plan_salespersons
    ADD CONSTRAINT fk_visit_plan_salespersons_plan_id FOREIGN KEY (plan_id) REFERENCES public.visit_plans(id) ON DELETE CASCADE;


--
-- Name: visit_plans fk_visit_plans_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.visit_plans
    ADD CONSTRAINT fk_visit_plans_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id);


--
-- Name: webhooks fk_webhooks_team_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.webhooks
    ADD CONSTRAINT fk_webhooks_team_id FOREIGN KEY (team_id) REFERENCES public.teams(id) ON DELETE CASCADE;


--
-- Name: worker_samples fk_worker_samples_worker_id; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.worker_samples
    ADD CONSTRAINT fk_worker_samples_worker_id FOREIGN KEY (worker_id) REFERENCES public.workers(id) ON DELETE CASCADE;


--
-- PostgreSQL database dump complete
--


