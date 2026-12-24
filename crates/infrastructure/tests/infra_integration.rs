use std::time::Duration;

use axum::{Json, Router, http::StatusCode, routing::get};
use nightly_domain::{ClusterConnectionStatus, QuotaLimits, ResourceType};
use nightly_infrastructure::{
    InfraError, ProxmoxConfig, ProxmoxReadOnlyClient,
    db::{
        self,
        audit::{NewAuditEvent, record_audit_event},
        projects::{create_project, get_project, list_projects},
        quotas::{ReserveQuotaParams, reserve_quota_and_create_task},
    },
};
use nightly_policy::PolicyError;
use secrecy::SecretString;
use sqlx::Row;
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

fn test_db_url() -> String {
    std::env::var("TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://nightly@127.0.0.1:5433/nightly_test".to_string())
}

async fn setup_test_pool() -> sqlx::PgPool {
    let pool = db::connect_pool(&test_db_url(), 20)
        .await
        .expect("connect to test database (run scripts/dev-db.ps1 first)");
    db::run_migrations(&pool).await.expect("run migrations");
    pool
}

async fn create_test_tenant(pool: &sqlx::PgPool, prefix: &str) -> Uuid {
    let slug = format!("{prefix}-{}", Uuid::new_v4().simple());
    let row = sqlx::query(
        "INSERT INTO tenants (slug, name, status) VALUES ($1, $2, 'active') RETURNING id",
    )
    .bind(&slug)
    .bind(format!("Tenant {slug}"))
    .fetch_one(pool)
    .await
    .expect("insert tenant");
    row.get("id")
}

#[tokio::test]
async fn cross_tenant_isolation_blocks_foreign_project_reads() {
    let pool = setup_test_pool().await;
    let tenant_a = create_test_tenant(&pool, "iso-a").await;
    let tenant_b = create_test_tenant(&pool, "iso-b").await;

    let project_a = create_project(&pool, tenant_a, "alpha", "Alpha", "Tenant A project", None)
        .await
        .expect("create project A");

    let fetched_by_a = get_project(&pool, tenant_a, project_a.id)
        .await
        .expect("query tenant A");
    assert!(fetched_by_a.is_some());

    let fetched_by_b = get_project(&pool, tenant_b, project_a.id)
        .await
        .expect("query tenant B");
    assert!(fetched_by_b.is_none());

    let list_b = list_projects(&pool, tenant_b).await.expect("list tenant B");
    assert!(list_b.is_empty());
}

#[tokio::test]
async fn concurrent_quota_reservations_never_exceed_limit() {
    let pool = setup_test_pool().await;
    let tenant_id = create_test_tenant(&pool, "quota").await;

    // Limit: 6 vCPUs
    let limits = QuotaLimits {
        max_cpu_cores: 6,
        max_memory_mib: 16384,
        max_storage_gib: 500,
        max_vms: 10,
        max_lxcs: 10,
        max_applications: Some(10),
        warn_threshold_pct: 80,
        critical_threshold_pct: 90,
    };

    sqlx::query(
        r#"
        INSERT INTO quota_policies (
            scope_type, scope_id, tenant_id,
            max_cpu_cores, max_memory_mib, max_storage_gib,
            max_vms, max_lxcs, max_applications,
            warn_threshold_pct, critical_threshold_pct,
            explicit_override, is_placeholder, note
        )
        VALUES ('tenant', $1, $1, $2, $3, $4, $5, $6, $7, 80, 90, FALSE, FALSE, 'test')
        "#,
    )
    .bind(tenant_id)
    .bind(limits.max_cpu_cores)
    .bind(limits.max_memory_mib)
    .bind(limits.max_storage_gib)
    .bind(limits.max_vms)
    .bind(limits.max_lxcs)
    .bind(limits.max_applications)
    .execute(&pool)
    .await
    .expect("insert quota policy");

    let project = create_project(&pool, tenant_id, "load", "Load", "", None)
        .await
        .expect("create project");

    // Fire 10 simultaneous reservations of 2 vCPU each (total 20 vCPU vs limit 6 vCPU)
    let mut handles = Vec::new();
    for i in 0..10 {
        let pool_c = pool.clone();
        let pid = project.id;
        handles.push(tokio::spawn(async move {
            reserve_quota_and_create_task(
                &pool_c,
                ReserveQuotaParams {
                    tenant_id,
                    project_id: pid,
                    user_id: None,
                    resource_type: ResourceType::Lxc,
                    cpu_cores: 2,
                    memory_mib: 512,
                    storage_gib: 10,
                    idempotency_key: format!("concurrent-{tenant_id}-{i}"),
                    ttl_minutes: 10,
                },
            )
            .await
        }));
    }

    let mut successes = 0usize;
    let mut quota_exceeded = 0usize;
    for handle in handles {
        match handle.await.expect("join task") {
            Ok(_) => successes += 1,
            Err(InfraError::Policy(PolicyError::QuotaExceeded { .. })) => quota_exceeded += 1,
            Err(other) => panic!("unexpected error: {other}"),
        }
    }

    assert_eq!(
        successes, 3,
        "exactly 3x2=6 vCPU reservations should succeed"
    );
    assert_eq!(
        quota_exceeded, 7,
        "remaining 7 reservations must be rejected"
    );

    let row = sqlx::query(
        "SELECT COALESCE(SUM(delta_cpu_cores), 0)::INT AS total FROM quota_reservations WHERE tenant_id = $1 AND status = 'active'",
    )
    .bind(tenant_id)
    .fetch_one(&pool)
    .await
    .expect("sum reserved");
    let total: i32 = row.get("total");
    assert_eq!(total, 6);
}

#[tokio::test]
async fn audit_events_table_rejects_update_and_delete() {
    let pool = setup_test_pool().await;
    let tenant_id = create_test_tenant(&pool, "audit").await;

    let id = record_audit_event(
        &pool,
        NewAuditEvent {
            tenant_id: Some(tenant_id),
            project_id: None,
            resource_id: None,
            task_id: None,
            approval_id: None,
            actor_kind: "system",
            actor_id: "integration-test",
            action: "audit_test_insert",
            policy_decision: "allowed",
            correlation_id: "corr-1",
            payload: serde_json::json!({"api_token_secret": "must-be-redacted"}),
            outcome: "succeeded",
        },
    )
    .await
    .expect("insert audit event");

    let payload: serde_json::Value = sqlx::query("SELECT payload FROM audit_events WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("fetch payload")
        .get("payload");
    assert_eq!(payload["api_token_secret"], "[REDACTED]");

    let update_res = sqlx::query("UPDATE audit_events SET outcome = 'tampered' WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await;
    assert!(
        update_res.is_err(),
        "UPDATE on audit_events must be rejected"
    );

    let delete_res = sqlx::query("DELETE FROM audit_events WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await;
    assert!(
        delete_res.is_err(),
        "DELETE on audit_events must be rejected"
    );
}

#[tokio::test]
async fn proxmox_read_only_client_fails_over_and_parses_cluster_state() {
    // Mock node 1: returns 502 Bad Gateway
    let node1_app = Router::new().route(
        "/api2/json/version",
        get(|| async { StatusCode::BAD_GATEWAY }),
    );
    let l1 = TcpListener::bind("127.0.0.1:0").await.expect("bind node1");
    let addr1 = l1.local_addr().unwrap();
    let j1 = tokio::spawn(async move {
        let _ = axum::serve(l1, node1_app).await;
    });

    // Mock node 2: returns realistic PVE 9.x read-only JSON
    let node2_app = Router::new()
        .route(
            "/api2/json/version",
            get(|| async {
                Json(serde_json::json!({
                    "data": { "version": "9.2.3", "release": "9.2" }
                }))
            }),
        )
        .route(
            "/api2/json/cluster/status",
            get(|| async {
                Json(serde_json::json!({
                    "data": [
                        { "type": "cluster", "name": "nite-cluster", "quorate": 1 },
                        { "type": "node", "name": "datacenter01", "online": 1, "ip": "10.77.0.1" },
                        { "type": "node", "name": "datacenter02", "online": 1, "ip": "10.77.0.2" },
                        { "type": "node", "name": "datacenter03", "online": 0, "ip": "10.77.0.3" }
                    ]
                }))
            }),
        )
        .route(
            "/api2/json/cluster/resources",
            get(|| async {
                Json(serde_json::json!({
                    "data": [
                        { "type": "node", "node": "datacenter01", "status": "online", "cpu": 0.23, "maxcpu": 16, "mem": 8589934592_i64, "maxmem": 34359738368_i64, "uptime": 36000 },
                        { "type": "qemu", "vmid": 105, "name": "app-vm", "node": "datacenter02", "status": "running", "cpu": 0.10, "maxcpu": 4, "mem": 2147483648_i64, "maxmem": 4294967296_i64, "maxdisk": 34359738368_i64 },
                        { "type": "lxc", "vmid": 201, "name": "web-lxc", "node": "datacenter01", "status": "stopped", "cpu": 0.0, "maxcpu": 2, "mem": 0, "maxmem": 1073741824_i64, "maxdisk": 8589934592_i64 },
                        { "type": "storage", "storage": "local-lvm", "node": "datacenter01", "plugintype": "lvmthin", "disk": 100000, "maxdisk": 500000, "status": "available" }
                    ]
                }))
            }),
        );
    let l2 = TcpListener::bind("127.0.0.1:0").await.expect("bind node2");
    let addr2 = l2.local_addr().unwrap();
    let j2 = tokio::spawn(async move {
        let _ = axum::serve(l2, node2_app).await;
    });

    let node2_url = format!("http://{addr2}");
    let client = ProxmoxReadOnlyClient::new(ProxmoxConfig {
        urls: vec![
            Url::parse(&format!("http://{addr1}")).unwrap(),
            Url::parse(&node2_url).unwrap(),
        ],
        api_token_id: Some("nightly-ro@pve!inventory".to_string()),
        api_token_secret: Some(SecretString::from("fake-test-secret".to_string())),
        ca_cert_path: None,
        insecure_skip_tls_verify: false,
        timeout: Duration::from_secs(3),
        app_env: "development".to_string(),
    })
    .expect("build client");

    let overview = client.refresh().await;
    assert!(matches!(
        overview.status,
        ClusterConnectionStatus::Connected
    ));
    assert!(overview.read_only_mode);
    assert_eq!(
        overview.active_endpoint.as_deref(),
        Some(format!("{node2_url}/").as_str())
    );
    assert_eq!(overview.cluster_name.as_deref(), Some("nite-cluster"));
    assert_eq!(overview.pve_version.as_deref(), Some("PVE 9.2.3"));
    assert_eq!(overview.quorate, Some(true));
    assert_eq!(overview.nodes.len(), 3);
    assert!(
        overview
            .nodes
            .iter()
            .any(|n| n.name == "datacenter03" && !n.online)
    );
    assert_eq!(overview.guests.len(), 2);
    assert_eq!(overview.guests[0].vmid, 105);
    assert_eq!(overview.guests[1].vmid, 201);
    assert_eq!(overview.storages.len(), 1);

    j1.abort();
    j2.abort();
}

#[tokio::test]
async fn vmid_allocator_skips_legacy_cluster_ids_and_approval_reject_releases_quota_and_vmid() {
    use nightly_infrastructure::db::{
        approvals::{approve_approval_and_create_task, reject_approval},
        resources::{ProposeCreateResourceParams, get_resource, propose_create_resource},
    };

    let pool = setup_test_pool().await;
    let tenant_id = create_test_tenant(&pool, "prop").await;
    let user_id: Uuid = sqlx::query(
        "INSERT INTO users (issuer, subject, email, display_name) VALUES ('test', $1, $2, 'Tester') RETURNING id",
    )
    .bind(format!("sub-{}", Uuid::new_v4()))
    .bind(format!("tester-{}@nite.tec.br", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .expect("insert user")
    .get("id");

    sqlx::query(
        r#"
        INSERT INTO quota_policies (
            scope_type, scope_id, tenant_id,
            max_cpu_cores, max_memory_mib, max_storage_gib,
            max_vms, max_lxcs, max_applications,
            warn_threshold_pct, critical_threshold_pct,
            explicit_override, is_placeholder, note
        )
        VALUES ('tenant', $1, $1, 4, 8192, 100, 2, 2, 10, 80, 90, FALSE, FALSE, 'test')
        "#,
    )
    .bind(tenant_id)
    .execute(&pool)
    .await
    .expect("insert quota");

    let project = create_project(&pool, tenant_id, "infra", "Infra", "", None)
        .await
        .expect("create project");

    // Simulate legacy cluster IDs matching NITE's real cluster (100..=105, 107, 108, 200..=204, 210..=250)
    let mut legacy_vmids: Vec<i64> = (100..=105).collect();
    legacy_vmids.extend([107, 108]);
    legacy_vmids.extend(200..=204);
    legacy_vmids.extend(210..=250);

    // 1. Propose LXC -> skips legacy IDs, reserves quota, stays pending_approval.
    let lxc_out = propose_create_resource(
        &pool,
        ProposeCreateResourceParams {
            tenant_id,
            project_id: project.id,
            requested_by_user_id: Some(user_id),
            requested_by_actor: "ai_agent:test".to_string(),
            app_env: "development".to_string(),
            resource_type: ResourceType::Lxc,
            hostname: "test-lxc".to_string(),
            node: "datacenter01".to_string(),
            template: "local:vztmpl/alpine-3.24-default_20261105_amd64.tar.xz".to_string(),
            os_type: "alpine".to_string(),
            storage_pool: "local-zfs".to_string(),
            bridge: "vmbr0".to_string(),
            ipv4_cidr: None,
            ssh_public_key: None,
            cpu_cores: 2,
            memory_mib: 1024,
            storage_gib: 10,
            existing_cluster_vmids: legacy_vmids.clone(),
        },
    )
    .await
    .expect("propose lxc");

    let lxc_vmid = lxc_out.resource.vmid.expect("allocated LXC VMID");
    assert!((200..=499).contains(&lxc_vmid));
    assert_eq!(lxc_out.resource.observed_state, "pending_approval");
    assert_eq!(lxc_out.approval.status, "pending");

    // 2. Propose VM -> gets a VM-range ID.
    let vm_out = propose_create_resource(
        &pool,
        ProposeCreateResourceParams {
            tenant_id,
            project_id: project.id,
            requested_by_user_id: Some(user_id),
            requested_by_actor: "user:test".to_string(),
            app_env: "development".to_string(),
            resource_type: ResourceType::Vm,
            hostname: "test-vm".to_string(),
            node: "datacenter01".to_string(),
            template: "local:iso/debian-13.5.0-amd64-DVD-1.iso".to_string(),
            os_type: "debian".to_string(),
            storage_pool: "local-zfs".to_string(),
            bridge: "vmbr0".to_string(),
            ipv4_cidr: None,
            ssh_public_key: None,
            cpu_cores: 2,
            memory_mib: 2048,
            storage_gib: 20,
            existing_cluster_vmids: legacy_vmids.clone(),
        },
    )
    .await
    .expect("propose vm");

    assert!((100..=199).contains(&vm_out.resource.vmid.expect("allocated VM VMID")));

    let approval_without_plan = approve_approval_and_create_task(
        &pool,
        tenant_id,
        vm_out.approval.id,
        user_id,
        Some("must be blocked without a reviewed plan"),
    )
    .await;
    assert!(approval_without_plan.is_err());

    // 3. Reject LXC approval -> releases quota reservation and its VMID.
    let rejected = reject_approval(&pool, tenant_id, lxc_out.approval.id, user_id, Some("no"))
        .await
        .expect("reject lxc");
    assert_eq!(rejected.status, "rejected");

    let cancelled_res = get_resource(&pool, tenant_id, lxc_out.resource.id)
        .await
        .expect("get resource")
        .expect("exists");
    assert_eq!(cancelled_res.observed_state, "cancelled");

    let vmid_status: String = sqlx::query("SELECT status FROM vmid_allocations WHERE vmid = $1")
        .bind(lxc_vmid)
        .fetch_one(&pool)
        .await
        .expect("vmid row")
        .get("status");
    assert_eq!(vmid_status, "released");

    let q_status: String = sqlx::query("SELECT status FROM quota_reservations WHERE id = $1")
        .bind(lxc_out.approval.reservation_id.unwrap())
        .fetch_one(&pool)
        .await
        .expect("quota row")
        .get("status");
    assert_eq!(q_status, "released");

    // 4. A later proposal reuses the released VMID, while the cancelled
    // resource remains as historical data with its original VMID.
    let reused_lxc = propose_create_resource(
        &pool,
        ProposeCreateResourceParams {
            tenant_id,
            project_id: project.id,
            requested_by_user_id: Some(user_id),
            requested_by_actor: "user:test".to_string(),
            app_env: "development".to_string(),
            resource_type: ResourceType::Lxc,
            hostname: "test-lxc-retry".to_string(),
            node: "datacenter01".to_string(),
            template: "local:vztmpl/alpine-3.24-default_20261105_amd64.tar.xz".to_string(),
            os_type: "alpine".to_string(),
            storage_pool: "local-zfs".to_string(),
            bridge: "vmbr0".to_string(),
            ipv4_cidr: None,
            ssh_public_key: None,
            cpu_cores: 2,
            memory_mib: 1024,
            storage_gib: 10,
            existing_cluster_vmids: (100..=105)
                .chain([107, 108])
                .chain(200..=204)
                .chain(210..=250)
                .collect(),
        },
    )
    .await
    .expect("reuse released VMID");
    assert_eq!(reused_lxc.resource.vmid, Some(lxc_vmid));
    assert_eq!(reused_lxc.resource.observed_state, "pending_approval");

    let old_vmid: Option<i32> = sqlx::query("SELECT vmid FROM resources WHERE id = $1")
        .bind(lxc_out.resource.id)
        .fetch_one(&pool)
        .await
        .expect("read cancelled resource VMID")
        .get("vmid");
    assert_eq!(old_vmid, Some(lxc_vmid));

    let vmid_row: (String, Option<Uuid>) =
        sqlx::query_as("SELECT status, resource_id FROM vmid_allocations WHERE vmid = $1")
            .bind(lxc_vmid)
            .fetch_one(&pool)
            .await
            .expect("read reused VMID allocation");
    assert_eq!(vmid_row.0, "reserved");
    assert_eq!(vmid_row.1, Some(reused_lxc.resource.id));
}

#[tokio::test]
async fn proxmox_provision_client_executes_power_action_and_polls_upid_against_mock() {
    use axum::routing::post;
    use nightly_infrastructure::{ProxmoxProvisionClient, ProxmoxProvisionConfig};

    let upid = "UPID:datacenter01:000123:00456:qmstart:205:nightly-prov@pve:";
    let upid_clone = upid.to_string();

    let mock_app = Router::new()
        .route(
            "/api2/json/version",
            get(|| async { Json(serde_json::json!({ "data": { "version": "9.2.3" } })) }),
        )
        .route(
            "/api2/json/nodes/datacenter01/lxc/205/status/start",
            post(move || {
                let u = upid_clone.clone();
                async move { Json(serde_json::json!({ "data": u })) }
            }),
        )
        .route(
            "/api2/json/nodes/datacenter01/tasks/{upid}/status",
            get(|| async {
                Json(serde_json::json!({
                    "data": { "status": "stopped", "exitstatus": "OK" }
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let client = ProxmoxProvisionClient::new(ProxmoxProvisionConfig {
        urls: vec![Url::parse(&format!("http://{addr}")).unwrap()],
        token_id: Some("nightly-prov@pve!opentofu".to_string()),
        token_secret: Some(SecretString::from("mock-secret".to_string())),
        ca_cert_path: None,
        insecure_skip_tls_verify: false,
        timeout: Duration::from_secs(3),
        app_env: "development".to_string(),
    })
    .expect("build provision client");

    let (base, returned_upid) = client
        .guest_power_action("datacenter01", "lxc", 205, "start_resource")
        .await
        .expect("start action");
    assert_eq!(returned_upid, upid);

    client
        .wait_for_upid(
            &base,
            "datacenter01",
            &returned_upid,
            Duration::from_secs(5),
        )
        .await
        .expect("upid OK");

    srv.abort();
}
