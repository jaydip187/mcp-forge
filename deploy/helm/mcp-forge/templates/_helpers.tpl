{{- define "mcp-forge.fullname" -}}
{{- if contains .Chart.Name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name .Chart.Name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "mcp-forge.labels" -}}
app.kubernetes.io/name: {{ .Chart.Name }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version }}
{{- end -}}

{{- define "mcp-forge.selector" -}}
app.kubernetes.io/name: {{ .root.Chart.Name }}
app.kubernetes.io/instance: {{ .root.Release.Name }}
app.kubernetes.io/component: {{ .role }}
{{- end -}}

{{- define "mcp-forge.image" -}}
{{ .Values.image.repository }}:{{ .Values.image.tag | default .Chart.AppVersion }}
{{- end -}}

{{- define "mcp-forge.serviceAccount" -}}
{{- if .Values.serviceAccount.create -}}{{ include "mcp-forge.fullname" . }}{{- else -}}default{{- end -}}
{{- end -}}

{{- define "mcp-forge.secretEnv" -}}
- name: {{ .env }}
  valueFrom:
    secretKeyRef:
      name: {{ .ref.name }}
      key: {{ .ref.key }}
{{- end -}}

{{/* Settings shared by both roles. */}}
{{- define "mcp-forge.env" -}}
{{- $s := .Values.secrets -}}
{{- if not .Values.kms }}{{ fail "set kms (e.g. aws-kms:<key ARN>)" }}{{ end }}
- name: MCP_FORGE_MODE
  value: hosted
- name: MCP_FORGE_BIND
  value: 0.0.0.0:7410
# The cluster collects the container's output; the data folder goes with the pod.
- name: MCP_FORGE_LOG_FILES
  value: "off"
- name: MCP_FORGE_BASE_DOMAIN
  value: {{ .Values.baseDomain | quote }}
- name: MCP_FORGE_PUBLIC_SCHEME
  value: {{ .Values.publicScheme | quote }}
- name: MCP_FORGE_KMS
  value: {{ .Values.kms | quote }}
{{- with .Values.kmsPrevious }}
- name: MCP_FORGE_KMS_PREVIOUS
  value: {{ . | quote }}
{{- end }}
{{- if .Values.metrics.enabled }}
- name: MCP_FORGE_METRICS_BIND
  value: {{ printf "0.0.0.0:%v" .Values.metrics.port | quote }}
{{- end }}
{{- with .Values.otlpEndpoint }}
- name: OTEL_EXPORTER_OTLP_ENDPOINT
  value: {{ . | quote }}
{{- end }}
- name: MCP_FORGE_UI
  value: {{ .Values.ui | quote }}
- name: MCP_FORGE_CALL_LOG_RETENTION_DAYS
  value: {{ .Values.callLogRetentionDays | quote }}
- name: MCP_FORGE_PURGE_GRACE_DAYS
  value: {{ .Values.purgeGraceDays | quote }}
{{ include "mcp-forge.secretEnv" (dict "env" "MCP_FORGE_DATABASE_URL" "ref" $s.databaseUrl) }}
{{ include "mcp-forge.secretEnv" (dict "env" "MCP_FORGE_OPERATOR_DATABASE_URL" "ref" $s.operatorDatabaseUrl) }}
{{ include "mcp-forge.secretEnv" (dict "env" "MCP_FORGE_REDIS_URL" "ref" $s.redisUrl) }}
{{ include "mcp-forge.secretEnv" (dict "env" "MCP_FORGE_OPERATOR_BOOTSTRAP_TOKEN" "ref" $s.bootstrapToken) }}
{{- if .Values.oidc.issuer }}
- name: MCP_FORGE_OIDC_ISSUER
  value: {{ .Values.oidc.issuer | quote }}
- name: MCP_FORGE_OIDC_CLIENT_ID
  value: {{ required "oidc.clientId is required with oidc.issuer" .Values.oidc.clientId | quote }}
{{- $_ := required "secrets.oidcClientSecret.name is required with oidc.issuer" $s.oidcClientSecret.name }}
{{ include "mcp-forge.secretEnv" (dict "env" "MCP_FORGE_OIDC_CLIENT_SECRET" "ref" $s.oidcClientSecret) }}
{{- end }}
{{- with .Values.trustedProxies }}
- name: MCP_FORGE_TRUSTED_PROXIES
  value: {{ . | quote }}
{{- end }}
{{- with .Values.userAgent }}
- name: MCP_FORGE_USER_AGENT
  value: {{ . | quote }}
{{- end }}
{{- with .Values.customDomains.dohUrl }}
- name: MCP_FORGE_DOH_URL
  value: {{ . | quote }}
{{- end }}
{{- with .Values.externalAuth }}
{{- if .issuer }}
- name: MCP_FORGE_EXTERNAL_AS_ISSUER
  value: {{ .issuer | quote }}
{{- with .jwksUrl }}
- name: MCP_FORGE_EXTERNAL_AS_JWKS_URL
  value: {{ . | quote }}
{{- end }}
{{- with .tenantClaim }}
- name: MCP_FORGE_EXTERNAL_AS_TENANT_CLAIM
  value: {{ . | quote }}
{{- end }}
{{- with .emailClaim }}
- name: MCP_FORGE_EXTERNAL_AS_EMAIL_CLAIM
  value: {{ . | quote }}
{{- end }}
{{- end }}
{{- end }}
{{- with .Values.extraEnv }}
{{ toYaml . }}
{{- end }}
{{- end -}}
