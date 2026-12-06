{{- define "mimir.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{- define "mimir.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{- define "mimir.labels" -}}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" }}
app.kubernetes.io/name: {{ include "mimir.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{- define "mimir.selector" -}}
app.kubernetes.io/name: {{ include "mimir.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "mimir.image" -}}
{{ .Values.image.repository }}:{{ .Values.image.tag | default .Chart.AppVersion }}
{{- end }}

{{- define "mimir.serviceAccountName" -}}
{{- if .Values.serviceAccount.create }}
{{- default (include "mimir.fullname" .) .Values.serviceAccount.name }}
{{- else }}
{{- default "default" .Values.serviceAccount.name }}
{{- end }}
{{- end }}

{{/* The Secret the chart keeps: generated keys, and values given inline. */}}
{{- define "mimir.secretName" -}}
{{ include "mimir.fullname" . }}
{{- end }}

{{/* Whether workers start: a token given inline or in a Secret. */}}
{{- define "mimir.workersOn" -}}
{{- if or .Values.workers.token .Values.workers.existingSecret }}true{{ end }}
{{- end }}

{{/* A value kept in the chart's Secret from an earlier install, or a new random one. */}}
{{- define "mimir.kept" -}}
{{- $s := lookup "v1" "Secret" .ctx.Release.Namespace (include "mimir.secretName" .ctx) }}
{{- if and $s $s.data (index $s.data .key) }}
{{- index $s.data .key | b64dec }}
{{- else }}
{{- randBytes 32 }}
{{- end }}
{{- end }}

{{- define "mimir.env" -}}
{{- range $k, $v := .Values.env }}
- name: {{ $k }}
  value: {{ $v | quote }}
{{- end }}
{{- end }}
