{{- define "omale.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "omale.fullname" -}}
{{- if .Values.fullnameOverride -}}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- $name := default .Chart.Name .Values.nameOverride -}}
{{- if contains $name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "omale.chart" -}}
{{- printf "%s-%s" .Chart.Name .Chart.Version | replace "+" "_" | trunc 63 | trimSuffix "-" -}}
{{- end -}}

{{- define "omale.serviceAccountName" -}}
{{- if .Values.serviceAccount.create -}}
{{- default (include "omale.fullname" .) .Values.serviceAccount.name -}}
{{- else -}}
{{- default "default" .Values.serviceAccount.name -}}
{{- end -}}
{{- end -}}

{{- define "omale.labels" -}}
helm.sh/chart: {{ include "omale.chart" . }}
app.kubernetes.io/name: {{ include "omale.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ include "omale.imageTag" . | trunc 63 | trimSuffix "-" | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
app.kubernetes.io/part-of: {{ include "omale.fullname" . }}
{{- end -}}

{{- define "omale.selectorLabels" -}}
app.kubernetes.io/name: {{ include "omale.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end -}}

{{/* Selector of one instance's pods. Call with (dict "root" $ "i" $inst). */}}
{{- define "omale.instanceSelectorLabels" -}}
{{ include "omale.selectorLabels" .root }}
app.kubernetes.io/component: {{ .i.slice }}
{{- end -}}

{{- define "omale.imageTag" -}}
{{- default .Chart.AppVersion .Values.image.tag -}}
{{- end -}}

{{- define "omale.image" -}}
{{- if not .Values.image.repository -}}
{{- fail "image.repository is required (the product image)" -}}
{{- end -}}
{{- if .Values.image.digest -}}
{{- printf "%s@%s" .Values.image.repository .Values.image.digest -}}
{{- else -}}
{{- printf "%s:%s" .Values.image.repository (include "omale.imageTag" .) -}}
{{- end -}}
{{- end -}}

{{/* The deployment units as a YAML list (parse with fromYaml → .items). Each
  entry carries every per-instance setting resolved against the top-level
  defaults, plus:
    slice    component label value (the instance name, or "server")
    base     resource name prefix (fullname, or fullname-<name>)
*/}}
{{- define "omale.instances" -}}
{{- $root := . -}}
{{- $fullname := include "omale.fullname" . -}}
{{- $defaults := dict
  "replicaCount" .Values.replicaCount
  "resources" .Values.resources
  "autoscaling" .Values.autoscaling
  "podDisruptionBudget" .Values.podDisruptionBudget
  "nodeSelector" .Values.nodeSelector
  "tolerations" .Values.tolerations
  "affinity" .Values.affinity
  "topologySpreadConstraints" .Values.topologySpreadConstraints
  "podAnnotations" .Values.podAnnotations
  "podLabels" .Values.podLabels
-}}
{{- $items := list -}}
{{- if .Values.instances -}}
{{- $seen := dict -}}
{{- range .Values.instances -}}
{{- if not .name -}}{{- fail "every entry of instances needs a name" -}}{{- end -}}
{{- if hasKey $seen .name -}}{{- fail (printf "instances: duplicate name %q" .name) -}}{{- end -}}
{{- $_ := set $seen .name true -}}
{{- if not .modules -}}{{- fail (printf "instances[%s].modules: list the modules this instance runs" .name) -}}{{- end -}}
{{- $i := mergeOverwrite (deepCopy $defaults) (omit (deepCopy .) "env") -}}
{{- $_ := set $i "env" (default (list) .env) -}}
{{- $_ := set $i "routes" (default (list) .routes) -}}
{{- $_ := set $i "slice" .name -}}
{{- $_ := set $i "base" (printf "%s-%s" $fullname .name | trunc 63 | trimSuffix "-") -}}
{{- $items = append $items $i -}}
{{- end -}}
{{- else -}}
{{- $i := deepCopy $defaults -}}
{{- $_ := set $i "name" "" -}}
{{- $_ := set $i "modules" .Values.modules -}}
{{- $_ := set $i "routes" .Values.routes -}}
{{- $_ := set $i "env" (list) -}}
{{- $_ := set $i "slice" "server" -}}
{{- $_ := set $i "base" $fullname -}}
{{- $items = append $items $i -}}
{{- end -}}
{{- dict "items" $items | toYaml -}}
{{- end -}}

{{/* One instance by name ("" = the first). Call with (dict "root" $ "name" x). */}}
{{- define "omale.instanceByName" -}}
{{- $items := (include "omale.instances" .root | fromYaml).items -}}
{{- $found := index $items 0 -}}
{{- if .name -}}
{{- $found = dict -}}
{{- range $items -}}{{- if eq .name $.name -}}{{- $found = . -}}{{- end -}}{{- end -}}
{{- if not $found -}}{{- fail (printf "no instance named %q" .name) -}}{{- end -}}
{{- end -}}
{{- toYaml $found -}}
{{- end -}}

{{/* Whether a PDB can hold (more than one pod). */}}
{{- define "omale.pdbUseful" -}}
{{- if .autoscaling.enabled -}}
{{- if gt (int .autoscaling.minReplicas) 1 -}}true{{- end -}}
{{- else if gt (int .replicaCount) 1 -}}true{{- end -}}
{{- end -}}

{{- define "omale.configMapName" -}}
{{- default (printf "%s-config" (include "omale.fullname" .)) .Values.config.existingConfigMap -}}
{{- end -}}

{{/* Helm reads every values number as a float64, and toToml writes a float
  as `50.0`, which an integer setting refuses at boot. Rewrites whole numbers
  as integers, in place, through maps and lists (a float setting still
  accepts an integer). Call on a deepCopy. */}}
{{- define "omale.wholeNumbersAsInts" -}}
{{- $d := . -}}
{{- range $k, $v := $d -}}
{{- if kindIs "float64" $v -}}
{{- if eq (float64 (int64 $v)) $v -}}{{- $_ := set $d $k (int64 $v) -}}{{- end -}}
{{- else if kindIs "map" $v -}}
{{- include "omale.wholeNumbersAsInts" $v -}}
{{- else if kindIs "slice" $v -}}
{{- $out := list -}}
{{- range $e := $v -}}
{{- if and (kindIs "float64" $e) (eq (float64 (int64 $e)) $e) -}}
{{- $out = append $out (int64 $e) -}}
{{- else -}}
{{- if kindIs "map" $e -}}{{- include "omale.wholeNumbersAsInts" $e -}}{{- end -}}
{{- $out = append $out $e -}}
{{- end -}}
{{- end -}}
{{- $_ := set $d $k $out -}}
{{- end -}}
{{- end -}}
{{- end -}}

{{- define "omale.configRendered" -}}
{{- if and (eq (default "dir" .Values.config.mode) "file") .Values.config.files }}
{{- fail "config.files needs config.mode dir (mode file reads 00-values.toml only)" }}
{{- end }}
{{- if or .Values.config.settings (eq (default "dir" .Values.config.mode) "file") }}
{{- $settings := deepCopy (default (dict) .Values.config.settings) }}
{{- include "omale.wholeNumbersAsInts" $settings }}
00-values.toml: |
{{ toToml $settings | indent 2 }}
{{- end }}
{{- range $file, $body := .Values.config.files }}
{{- if not (hasSuffix ".toml" $file) }}{{ fail (printf "config.files: %q must end in .toml (only *.toml files are read)" $file) }}{{ end }}
{{ $file }}: |
{{ $body | indent 2 }}
{{- end }}
{{- end -}}

{{/* Env of a container. Call with (dict "root" $ "i" $inst). */}}
{{- define "omale.env" -}}
{{- $v := .root.Values -}}
- name: OMALE_ADDR
  value: {{ printf "0.0.0.0:%d" (int $v.ports.app) | quote }}
{{- if $v.operator.enabled }}
- name: OMALE_OPERATOR_ADDR
  value: {{ printf "0.0.0.0:%d" (int $v.ports.operator) | quote }}
{{- end }}
{{- if $v.database.existingSecret.name }}
- name: OMALE_DATABASE_URL
  valueFrom:
    secretKeyRef:
      name: {{ $v.database.existingSecret.name }}
      key: {{ $v.database.existingSecret.key | default "uri" }}
{{- else if $v.database.url }}
- name: OMALE_DATABASE_URL
  value: {{ $v.database.url | quote }}
{{- end }}
{{- if $v.credentialKey.existingSecret.name }}
- name: OMALE_CREDENTIAL_KEY
  valueFrom:
    secretKeyRef:
      name: {{ $v.credentialKey.existingSecret.name }}
      key: {{ required "credentialKey.existingSecret.key is required with its name" $v.credentialKey.existingSecret.key }}
{{- end }}
{{- if $v.metrics.token.existingSecret.name }}
- name: OMALE_METRICS_TOKEN
  valueFrom:
    secretKeyRef:
      name: {{ $v.metrics.token.existingSecret.name }}
      key: {{ required "metrics.token.existingSecret.key is required with its name" $v.metrics.token.existingSecret.key }}
{{- end }}
{{- if .i.modules }}
- name: OMALE_MODULES
  value: {{ join "," .i.modules | quote }}
{{- end }}
{{- if $v.config.enabled }}
{{- if eq (default "dir" $v.config.mode) "file" }}
- name: OMALE_CONFIG_FILE
  value: {{ printf "%s/00-values.toml" (trimSuffix "/" $v.config.mountPath) | quote }}
{{- else }}
- name: OMALE_CONFIG_DIR
  value: {{ $v.config.mountPath | quote }}
{{- end }}
{{- end }}
{{- range $name, $ref := $v.secretEnv }}
- name: {{ $name }}
  valueFrom:
    secretKeyRef:
      name: {{ required (printf "secretEnv.%s.name is required" $name) $ref.name }}
      key: {{ required (printf "secretEnv.%s.key is required" $name) $ref.key }}
      {{- if hasKey $ref "optional" }}
      optional: {{ $ref.optional }}
      {{- end }}
{{- end }}
{{- with $v.env }}
{{ toYaml . }}
{{- end }}
{{- with .i.env }}
{{ toYaml . }}
{{- end }}
{{- end -}}

{{- define "omale.envFrom" -}}
{{- if .Values.secret.create }}
- secretRef:
    name: {{ include "omale.fullname" . }}-env
{{- end }}
{{- with .Values.envFrom }}
{{ toYaml . }}
{{- end }}
{{- end -}}

{{- define "omale.volumeMounts" -}}
- name: tmp
  mountPath: /tmp
{{- if .Values.config.enabled }}
- name: config
  mountPath: {{ .Values.config.mountPath }}
  readOnly: true
{{- end }}
{{- with .Values.extraVolumeMounts }}
{{ toYaml . }}
{{- end }}
{{- end -}}

{{- define "omale.volumes" -}}
- name: tmp
  emptyDir: {}
{{- if .Values.config.enabled }}
- name: config
  configMap:
    name: {{ include "omale.configMapName" . }}
{{- end }}
{{- with .Values.extraVolumes }}
{{ toYaml . }}
{{- end }}
{{- end -}}

{{/* Annotations that roll pods when chart-rendered config/secrets change. */}}
{{- define "omale.checksums" -}}
{{- if and .Values.config.enabled (not .Values.config.existingConfigMap) }}
checksum/config: {{ include "omale.configRendered" . | sha256sum }}
{{- end }}
{{- if .Values.secret.create }}
checksum/secret: {{ toYaml .Values.secret.stringData | sha256sum }}
{{- end }}
{{- end -}}
