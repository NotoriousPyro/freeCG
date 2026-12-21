> This document covers the upstream SpannerCG reference. See [freeCG](../README.md) for the current project.

# Deploy SpannerCG with Terraform

This directory provides an Infrastructure-as-Code alternative (and companion) to `spannercg setup` for platform teams deploying SpannerCG on Google Cloud.

> **Compatibility:** the template ships with this repository and inside the `@google-cloud/spannercg` npm package (`$(npm root -g)/@google-cloud/spannercg/terraform` after a global install). The managed sync job installs `@google-cloud/spannercg@<sync_spannercg_version>` (default `0.1.19`; 0.1.17 or later is required). The bundled `modules/spannercg/schemas/*.sql` files are copies of the CLI's own `src/db/schema.spanner.sql` and `src/registry/schema.registry.sql`, refreshed by `npm run build` and checked by the unit tests. The legacy unscoped `spannercg` npm package (0.1.6 and earlier) is not supported: it expects different environment variables.

You can use it in two ways:
1. **Standalone root template (`terraform/`)**: Copy `terraform.tfvars.example` to `terraform.tfvars` and run `terraform apply`.
2. **Reusable Terraform module (`terraform/modules/spannercg`)**: Reference the module from your existing organization Terraform repository.

---

## What It Provisions (Parity + Extensions Beyond the CLI)

| Component | `spannercg` CLI Mechanism | Terraform Equivalent |
|---|---|---|
| **Required APIs** | Manual / pre-enabled in project | `google_project_service` (`spanner`, plus `iam`, `sts`, `run`, `cloudscheduler`, `secretmanager` as enabled; `disable_on_destroy = false`) |
| **Spanner Instance** | `spannercg setup` creates `spanner-code-knowledge` (`ENTERPRISE`, `regional-us-central1`, autoscales 1–3 nodes, 65% CPU / 95% storage) or validates an existing Enterprise instance | `google_spanner_instance.this` with identical defaults (`create_instance = true`), or `data.google_spanner_instance.existing` with an Enterprise edition postcondition (`create_instance = false`) |
| **Registry / Catalog DB** | Created by `spannercg setup` (or lazily on first `spannercg index`) as `codegraph-registry` using `schema.registry.sql` | Pre-provisioned `google_spanner_database.registry` (`codegraph-registry`) with the exact `schema.registry.sql` DDL so `spannercg connect` and `spannercg status` work immediately |
| **Per-Repo Graph DBs** | Created on demand by `spannercg index` (`cg-<repo-slug>` using `schema.spanner.sql`) | **Two supported modes:** leave `repos = []` for dynamic CLI creation, or list `repos = ["acme/payments-service", ...]` to pre-provision `cg-*` databases with `schema.spanner.sql` and run CI without `roles/spanner.databaseAdmin` |
| **IAM & Keyless CI** | Granted manually by a GCP admin | Instance-level IAM for engineer readers (`roles/spanner.databaseReader`), platform writers/admins (`databaseUser` / `databaseAdmin`), a keyless CI Service Account, and optional GitHub Actions / GitLab CI Workload Identity Federation (OIDC) |
| **Managed `spannercg sync` Runner** | Operated in external CI | Optional serverless **Cloud Run v2 Job + Cloud Scheduler** cron (`enable_managed_sync_job = true`) that fans out one parallel task per repository using configurable `sync_*` flags and Secret Manager Git auth |

---

## Quick Start (Standalone Template)

### Prerequisites
- [Terraform](https://developer.hashicorp.com/terraform/install) `>= 1.5.0` and the `hashicorp/google` provider `>= 6.4.0` (first release with `google_spanner_instance.edition`)
- Google Cloud SDK (`gcloud auth application-default login`) with permissions to manage Spanner, Service Accounts, and IAM in your target project

### 1. Configure variables

```bash
cd terraform
cp terraform.tfvars.example terraform.tfvars
```

Edit `terraform.tfvars` with your `project_id`, engineer `reader_members`, and platform `writer_members`.

### 2. Provision infrastructure

```bash
terraform init
terraform plan
terraform apply
```

### 3. Configure your operator machine & onboard repos

Write the Terraform-generated machine configuration (equivalent to running `spannercg setup`):

```bash
mkdir -p ~/.config/spannercg
terraform output -raw machine_config_json > ~/.config/spannercg/config.json
```

Then onboard any repository as usual:

```bash
cd /path/to/your-repo
spannercg census
spannercg index --scip path/to/index.scip
git add spannercg.json && git commit -m "spannercg: onboard to shared graph"
```

### 4. Share coordinates with engineers

Print the ready-to-share onboarding snippet for your engineering team:

```bash
terraform output -raw engineer_connect_instructions
```

Engineers granted `roles/spanner.databaseReader` via `reader_members` run the printed commands: install the CLI, sign in with **both** `gcloud auth login` and `gcloud auth application-default login` (`spannercg connect` checks for an active gcloud account as well as Application Default Credentials), then `spannercg connect --project … --instance … --registry-db …`.

---

## Choosing a Database Lifecycle Mode

### Mode A: Dynamic CLI Onboarding (Default — mimics `spannercg setup` + `spannercg index`)

Keep `repos = []` and `grant_writer_database_admin = true` (and `grant_ci_database_admin = true` if CI onboards new repos).

- Terraform manages the Enterprise Spanner instance, the `codegraph-registry` catalog database, and IAM.
- Running `spannercg index` creates `cg-<repo>` databases automatically, and `spannercg drop-repo` removes them cleanly.

### Mode B: Strict IaC / Least-Privilege Mode (Zero runtime `databaseAdmin` in CI)

In regulated environments where CI pipelines must not hold `roles/spanner.databaseAdmin`:

```hcl
repos = [
  "acme/payments-service",
  "acme/checkout-web",
]

grant_ci_database_admin     = false
grant_writer_database_admin = false
admin_members               = ["group:platform-admins@acme.com"]

```

> **Custom database names (`repo_database_overrides`):** repo IDs map to `cg-<slug>` cut to 30 characters, so two long IDs can collide (the plan fails with a precondition error that tells you so). Give one of them an explicit name, e.g. `repo_database_overrides = { "acme/payments-service-backend-api-v3" = "cg-acme-payments-api-v3" }`. Once a repo is registered, every CLI reads its database name from the registry, so only the **first** publish must name it explicitly. The managed sync job does that automatically. For a manual first `spannercg index`, export the `ci_environment_variables` output plus the two selectors (the database pin is honored only when the `SPANNERCG_SPANNER_*` connection variables also come from the environment):
>
> ```bash
> export SPANNERCG_SPANNER_BACKEND=cloud SPANNERCG_SPANNER_PROJECT=acme-prod \
>        SPANNERCG_SPANNER_INSTANCE=spanner-code-knowledge SPANNERCG_REGISTRY_DATABASE=codegraph-registry
> SPANNERCG_REGISTRY_REPO_ID=acme/payments-service-backend-api-v3 \
> SPANNERCG_SPANNER_DATABASE=cg-acme-payments-api-v3 spannercg index --scip path/to/index.scip
> ```

> **Note on DDL drift protection:** Both `google_spanner_database.registry` and `google_spanner_database.repo_graph` configure `lifecycle { ignore_changes = [ddl] }`. The provider never reads DDL back from Spanner, and it plans a destructive **replacement** for any `ddl` change other than appending statements, so the bundled schema is applied **only when a database is created**. Consequently, upgrading the bundled schema files later does not alter databases that already exist; apply such changes with `gcloud spanner databases ddl update` instead.
>
> **Adopting an existing deployment:** if `spannercg setup` / `spannercg index` already created the instance or databases, `terraform import` them first (e.g. `terraform import 'module.spannercg.google_spanner_database.registry[0]' projects/<project>/instances/<instance>/databases/codegraph-registry`) or set `create_instance = false` / `create_registry_database = false`; otherwise the apply fails with `ALREADY_EXISTS`.

---

## Configuring `spannercg sync` (Managed GCP Job vs. External CI)

You can run incremental `spannercg sync` either **serverless inside GCP** (Cloud Run v2 Job + Cloud Scheduler) or from **your existing CI** (GitHub Actions / GitLab CI via Workload Identity Federation). Both share the same `sync_*` options:

| Variable | CLI Flag / Env Equivalent | Default | Purpose |
|---|---|---|---|
| `sync_ephemeral` | `--ephemeral` | `true` | Stateless incremental sync: hydrates changed file state from Spanner and leaves no `.spannercg/` state behind |
| `sync_no_scip_guard` | `--no-scip-guard` | `false` | Permits syncing without a SCIP artifact over a previously SCIP-verified graph |
| `sync_store_source` | `--store-source` / `--no-store-source` | `null` | Store verbatim source in Spanner (`null` defers to the repo's `spannercg.json` `storeSource`, else the CLI default of not storing). Per-target override: `store_source` |
| `sync_verbose` | `--verbose` / `SPANNERCG_VERBOSE=1` | `false` | Emits `[hydrate-timing]` and `[push-timing]` breakdowns |
| `sync_quiet` | `--quiet` | `false` | Suppresses non-error progress output |
| `sync_scip_paths` | `--scip <path>` | `[]` | Relative SCIP file/directory paths within the checkout |
| `sync_push_workers` | `SPANNERCG_PUSH_WORKERS` | `null` | Pins worker count (`1–64`); `null` auto-sizes from row volume and CPU cores |
| `sync_push_max_workers` | `SPANNERCG_PUSH_MAX_WORKERS` | `null` | Caps auto-sized push workers |
| `sync_batchwrite_concurrency` | `SPANNERCG_BATCHWRITE_CONCURRENCY` | `null` | Per-worker `BatchWrite` RPC concurrency |
| `sync_hydrate_read_concurrency` | `SPANNERCG_HYDRATE_READ_CONCURRENCY` | `null` | Concurrent Spanner read limit during `--ephemeral` hydration |
| `sync_write_deadline_ms` | `SPANNERCG_WRITE_DEADLINE_MS` | `null` | Commit / BatchWrite gRPC deadline in milliseconds |
| `enable_sync_hydration_index` | n/a | `false` | **Deprecated, no effect.** `idx_unresolved_file_path` is part of the base graph schema |

### Option A: Managed Cloud Run v2 Job + Cloud Scheduler (`enable_managed_sync_job = true`)

Provisions a Cloud Run v2 Job running as `spannercg-ci-writer` (`grant_ci_database_admin = false` recommended since `sync` never creates databases). Each execution launches **`length(sync_targets)` tasks in parallel**, syncing every repo concurrently on a cron schedule. Each task installs `sync_spannercg_package@sync_spannercg_version` (default `@google-cloud/spannercg@0.1.19`; versions before 0.1.17 expect the removed `SPANNERCG_REGISTRY_*` variables and will not work) unless you pre-bake the CLI into `sync_container_image`.

> **Every sync target needs an existing graph database.** `spannercg sync` never creates a database. Either list the repo in `repos` so Terraform pre-provisions its `cg-*` database (the first sync then behaves as a full index), or run `spannercg index` for it once before the job runs.


```hcl
enable_managed_sync_job  = true
grant_ci_database_admin  = false
sync_region              = "us-central1"
sync_schedule            = "*/30 * * * *" # Every 30 minutes
sync_git_token_secret_id = "github-readonly-pat" # Secret Manager secret (optional, for private repos)

sync_targets = [
  {
    repo_id       = "acme/payments-service"
    git_url       = "https://github.com/acme/payments-service.git"
    branch        = "main"
    no_scip_guard = true
  },
  {
    repo_id             = "acme/checkout-web"
    git_url             = "https://github.com/acme/checkout-web.git"
    branch              = "main"
    # When using a custom Artifact Registry `sync_container_image` with SCIP tools baked in:
    scip_generator_args = ["scip-typescript", "index", "--output", "index.scip"]
    scip_paths          = ["index.scip"]
  },
]
```

Trigger an immediate on-demand sync anytime using the generated output command:

```bash
eval "$(terraform output -raw managed_sync_job_execute_command)"
```

> **SCIP-built repositories:** once a repository has been indexed with `--scip`, the registry marks it `artifact_policy = 'required'`, and a sync without a SCIP artifact is **refused** so compiler-verified results are never silently replaced by best-effort matches. The default `node:22-bookworm` image has no SCIP indexers and the runner does not install the repository's build dependencies, so for such repositories choose one of:
> - `no_scip_guard = true` on the target: an explicit, per-run acknowledgement (spannercg >= 0.1.18). Files changed since the last SCIP run are re-indexed best-effort; the repo's policy stays `required`, so the next `--scip` run (e.g. from CI) restores full precision.
> - A custom `sync_container_image` that can build the code and produce the artifact (`scip_generator_args` + `scip_paths`).
> - Syncing that repository from the CI pipeline that already builds it (`spannercg sync --scip …`, see Option B) instead of the managed job.

### Option B: External CI Sync (GitHub Actions + Workload Identity Federation)

When `enable_workload_identity_federation = true` and `wif_oidc_provider_type = "github"`, use the Terraform outputs (`workload_identity_provider_name`, `ci_service_account_email`, `ci_environment_variables`, and `ci_sync_command`) in your workflow:

> **Org policy:** if your organization enforces `constraints/iam.workloadIdentityPoolProviders`, the OIDC issuer (`https://token.actions.githubusercontent.com`, `https://gitlab.com`, or your `wif_issuer_uri`) must be on its allow list; otherwise creating the provider fails with `FAILED_PRECONDITION: … Org Policy violated`.

```yaml
name: SpannerCG Sync
on:
  push:
    branches: [main]

permissions:
  contents: read
  id-token: write

jobs:
  sync-graph:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - uses: google-github-actions/auth@v2
        with:
          workload_identity_provider: ${{ vars.SPANNERCG_WIF_PROVIDER }}
          service_account: ${{ vars.SPANNERCG_CI_SERVICE_ACCOUNT }}

      - uses: actions/setup-node@v4
        with:
          node-version: '22'

      - run: npm install -g @google-cloud/spannercg@0.1.19

      # Build your language SCIP artifact(s) here, then sync the delta
      # (values from the `ci_environment_variables` output):
      - run: spannercg sync --ephemeral --scip build/index.scip
        env:
          SPANNERCG_SPANNER_BACKEND: cloud
          SPANNERCG_SPANNER_PROJECT: acme-prod
          SPANNERCG_SPANNER_INSTANCE: spanner-code-knowledge
          SPANNERCG_REGISTRY_DATABASE: codegraph-registry
```

Do not set `SPANNERCG_REGISTRY_PROJECT` or `SPANNERCG_REGISTRY_INSTANCE`: the CLI removed them and exits with an error if either is present. The `ci_environment_variables` output contains exactly the supported set. `--ephemeral` is accepted by every release; 0.1.19 and later call it `--no-local-state` and keep `--ephemeral` as a deprecated alias.

### Upgrading the CLI version on an existing deployment

Changing `sync_spannercg_version` (or moving from the legacy `spannercg` package) while graphs already exist is not a safe in-place change: in testing, a stateless `spannercg sync` from 0.1.18 over graphs published by 0.1.6 removed every node and edge while exiting successfully. After changing the CLI version, re-publish each repo: run `spannercg index` for it, or recreate its `cg-*` database (`terraform apply -replace='module.spannercg.google_spanner_database.repo_graph["<repoId>"]'`) and let the next sync perform a full index. Then confirm the graph is populated (`spannercg status --repo <repoId>`) before relying on it.

---

## Using as a Reusable Module

```hcl
module "spannercg" {
  # Pin to a spannercg release tag (v0.1.19 or later).
  source = "github.com/cloudspannerecosystem/spannercg//terraform/modules/spannercg?ref=v0.1.19"

  project_id    = "acme-prod"
  instance_name = "spanner-code-knowledge"
  region_config = "regional-us-central1"

  reader_members = ["group:engineering@acme.com"]
  writer_members = ["group:platform-team@acme.com"]

  repos                   = ["acme/payments-service"]
  grant_ci_database_admin = false

  enable_managed_sync_job = true
  sync_schedule           = "*/30 * * * *"
  sync_targets = [
    {
      repo_id       = "acme/payments-service"
      git_url       = "https://github.com/acme/payments-service.git"
      no_scip_guard = true
    }
  ]
}
```

---

## Security Posture by Default

- **No static credentials:** Never creates `google_service_account_key` resources. Private Git repo tokens for the managed Cloud Run sync job are mounted exclusively from **Google Secret Manager** (`sync_git_token_secret_id`), passed via in-memory Git HTTP headers (`GIT_CONFIG_*`), and stripped before running SCIP tools or `spannercg`.
- **Zero shell injection:** The Cloud Run sync runner invokes binaries exclusively via Node.js `execFileSync` argv arrays (no shell interpolation), enforces an explicit SCIP binary allow-list, and validates checkout/artifact directory boundaries.
- **Separation of duties:** Cloud Scheduler uses a dedicated invoker Service Account granted `roles/run.invoker` on the single Cloud Run sync job only, while the sync job executes as `spannercg-ci-writer`.
- **Fail-closed OIDC federation:** Workload Identity Federation enforces a non-empty CEL `attribute_condition` scoped to your GitHub org/repositories or GitLab namespace/projects.
- **Deletion protection:** `deletion_protection = true` (default) enables Terraform-level deletion protection on all Terraform-managed Spanner databases and the Cloud Run v2 sync job, and API-level drop protection (`enable_drop_protection`) on the registry database. Spanner then refuses to drop the registry, or to delete the instance that holds it, from any interface (console, `gcloud`, scripts). Per-repo `cg-*` databases are left droppable so `spannercg drop-repo` keeps working. To tear everything down, set `deletion_protection = false`, run `terraform apply`, then `terraform destroy`.

---

## Testing the Template

`modules/spannercg/tests/*.tftest.hcl` exercise the module's validations, preconditions, and generated sync-job configuration against a mocked Google provider (no credentials or cloud resources needed; Terraform `>= 1.7`):

```bash
cd terraform/modules/spannercg
terraform init -backend=false
terraform test
```
