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
async fn individual_user_quotas_are_isolated_and_tenant_cap_still_applies() {
    use nightly_infrastructure::db::quotas::{
        get_user_quota_summary, upsert_tenant_quota_policy, upsert_user_quota_policy,
    };
    let pool = setup_test_pool().await;
    let tenant = create_test_tenant(&pool, "individual-quota").await;
    let users: Vec<Uuid> = {
        let mut ids = Vec::new();
        for label in ["a", "b"] {
            let email = format!("{}-{}@unijorge.com.br", label, Uuid::new_v4());
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,$1) RETURNING id",
            )
            .bind(&email)
            .fetch_one(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,'user')",
            )
            .bind(tenant)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
            ids.push(id);
        }
        ids
    };
    let projects = [
        create_project(&pool, tenant, "one", "One", "", Some(users[0]))
            .await
            .unwrap(),
        create_project(&pool, tenant, "two", "Two", "", Some(users[1]))
            .await
            .unwrap(),
    ];
    let limits = QuotaLimits {
        max_cpu_cores: 2,
        max_memory_mib: 4096,
        max_storage_gib: 100,
        max_vms: 4,
        max_lxcs: 4,
        max_applications: Some(4),
        warn_threshold_pct: 80,
        critical_threshold_pct: 90,
    };
    let mut tenant_limits = limits;
    tenant_limits.max_cpu_cores = 4;
    upsert_tenant_quota_policy(&pool, tenant, &tenant_limits, "tenant", users[0])
        .await
        .unwrap();
    for user in &users {
        upsert_user_quota_policy(&pool, tenant, *user, &limits, "individual", users[0])
            .await
            .unwrap();
    }
    let reserve = |user_id, project_id, cpu_cores| ReserveQuotaParams {
        tenant_id: tenant,
        project_id,
        user_id: Some(user_id),
        resource_type: ResourceType::Lxc,
        cpu_cores,
        memory_mib: 512,
        storage_gib: 5,
        idempotency_key: Uuid::new_v4().to_string(),
        ttl_minutes: 5,
    };
    reserve_quota_and_create_task(&pool, reserve(users[0], projects[0].id, 2))
        .await
        .unwrap();
    assert!(
        reserve_quota_and_create_task(&pool, reserve(users[0], projects[0].id, 1))
            .await
            .is_err()
    );
    reserve_quota_and_create_task(&pool, reserve(users[1], projects[1].id, 2))
        .await
        .unwrap();
    let mut raised_user_limit = limits;
    raised_user_limit.max_cpu_cores = 3;
    upsert_user_quota_policy(
        &pool,
        tenant,
        users[0],
        &raised_user_limit,
        "raised",
        users[0],
    )
    .await
    .unwrap();
    assert!(
        reserve_quota_and_create_task(&pool, reserve(users[0], projects[0].id, 1))
            .await
            .is_err()
    );
    let a = get_user_quota_summary(&pool, tenant, users[0])
        .await
        .unwrap();
    let b = get_user_quota_summary(&pool, tenant, users[1])
        .await
        .unwrap();
    assert_eq!(a.reserved.cpu_cores, 2);
    assert_eq!(b.reserved.cpu_cores, 2);
    assert_eq!(a.limits.max_cpu_cores, 3);
}

#[tokio::test]
async fn role_changes_preserve_bootstrap_and_last_admin() {
    use nightly_domain::Role;
    use nightly_infrastructure::db::auth::set_tenant_user_role;
    let pool = setup_test_pool().await;
    let tenant = create_test_tenant(&pool, "roles").await;
    let bootstrap_email = format!("bootstrap-{}@unijorge.com.br", Uuid::new_v4());
    let other_email = format!("other-{}@unijorge.com.br", Uuid::new_v4());
    let bootstrap: Uuid = sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,'Bootstrap') RETURNING id")
        .bind(&bootstrap_email).fetch_one(&pool).await.unwrap();
    let other: Uuid = sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,'Other') RETURNING id")
        .bind(&other_email).fetch_one(&pool).await.unwrap();
    for (user, role) in [(bootstrap, "admin"), (other, "user")] {
        sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,$3)")
            .bind(tenant)
            .bind(user)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert!(
        set_tenant_user_role(
            &pool,
            tenant,
            bootstrap,
            Role::User,
            &bootstrap_email,
            bootstrap
        )
        .await
        .is_err()
    );
    set_tenant_user_role(
        &pool,
        tenant,
        other,
        Role::Admin,
        &bootstrap_email,
        bootstrap,
    )
    .await
    .unwrap();
    set_tenant_user_role(
        &pool,
        tenant,
        other,
        Role::User,
        &bootstrap_email,
        bootstrap,
    )
    .await
    .unwrap();
    assert!(
        set_tenant_user_role(&pool, tenant, bootstrap, Role::User, "", bootstrap)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn bootstrap_promotes_only_microsoft_identity_when_dev_copy_exists() {
    use nightly_infrastructure::db::auth::ensure_bootstrap_admin_role;

    let pool = setup_test_pool().await;
    let tenant = create_test_tenant(&pool, "bootstrap-identity").await;
    let email = format!("bootstrap-{}@unijorge.com.br", Uuid::new_v4());
    let microsoft_issuer = "https://login.microsoftonline.com/test-tenant/v2.0";

    for issuer in [microsoft_issuer, "nightly-dev-local"] {
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (issuer, subject, email, display_name) VALUES ($1, $2, $3, 'Bootstrap') RETURNING id",
        )
        .bind(issuer)
        .bind(format!("{issuer}-{email}"))
        .bind(&email)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO tenant_memberships (tenant_id, user_id, role) VALUES ($1, $2, 'user')",
        )
        .bind(tenant)
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
    }

    assert_eq!(
        ensure_bootstrap_admin_role(&pool, tenant, &email)
            .await
            .unwrap(),
        1
    );
    let rows = sqlx::query(
        "SELECT u.issuer, m.role FROM users u JOIN tenant_memberships m ON m.user_id=u.id WHERE m.tenant_id=$1 ORDER BY u.issuer",
    )
    .bind(tenant)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let issuer: String = row.get("issuer");
        let role: String = row.get("role");
        assert_eq!(
            role,
            if issuer == microsoft_issuer {
                "admin"
            } else {
                "user"
            }
        );
    }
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
        )
        .route(
            "/api2/json/nodes/datacenter01/qemu",
            get(|| async {
                Json(serde_json::json!({"data": [
                    {"vmid": 900, "name": "debian-template", "template": 1, "maxdisk": 8589934592_i64},
                    {"vmid": 901, "name": "regular-vm", "template": 0, "maxdisk": 8589934592_i64}
                ]}))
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
    let catalog = client.get_catalog().await;
    assert!(
        catalog
            .templates
            .iter()
            .any(|t| t.volid == "vm-template:900"
                && t.node == "datacenter01"
                && t.content_type == "vm-template")
    );
    assert!(
        !catalog
            .templates
            .iter()
            .any(|t| t.volid == "vm-template:901")
    );

    j1.abort();
    j2.abort();
}

#[tokio::test]
async fn vmid_allocator_skips_legacy_cluster_ids_and_approval_reject_releases_quota_and_vmid() {
    use nightly_infrastructure::db::{
        approvals::{
            approve_approval_and_create_task, create_plan_task, reject_approval,
            save_approval_plan_output,
        },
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
            ssh_username: None,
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
            template: "vm-template:900".to_string(),
            os_type: "debian".to_string(),
            storage_pool: "local-zfs".to_string(),
            bridge: "vmbr0".to_string(),
            ipv4_cidr: None,
            ssh_public_key: Some("ssh-ed25519 test-fixture".to_string()),
            ssh_username: Some("debian-template".to_string()),
            cpu_cores: 2,
            memory_mib: 2048,
            storage_gib: 20,
            existing_cluster_vmids: legacy_vmids.clone(),
        },
    )
    .await
    .expect("propose vm");

    assert!((100..=199).contains(&vm_out.resource.vmid.expect("allocated VM VMID")));
    assert_eq!(
        vm_out.approval.normalized_params["template"],
        "vm-template:900"
    );
    assert_eq!(
        vm_out.approval.normalized_params["ssh_username"],
        "debian-template"
    );
    let listed =
        nightly_infrastructure::db::resources::list_resources(&pool, tenant_id, Some(project.id))
            .await
            .expect("list resources");
    assert_eq!(
        listed
            .iter()
            .find(|r| r.id == vm_out.resource.id)
            .and_then(|r| r.ssh_username.as_deref()),
        Some("debian-template")
    );

    let approval_without_plan = approve_approval_and_create_task(
        &pool,
        tenant_id,
        vm_out.approval.id,
        user_id,
        Some("must be blocked without a reviewed plan"),
        None,
    )
    .await;
    assert!(matches!(
        approval_without_plan,
        Err(InfraError::Domain(nightly_domain::DomainError::Conflict(_)))
    ));

    let approval_id = vm_out.approval.id;
    let old_plan = create_plan_task(&pool, tenant_id, approval_id, user_id)
        .await
        .expect("request first plan");
    save_approval_plan_output(&pool, tenant_id, approval_id, old_plan.id, "first plan")
        .await
        .expect("publish first plan");
    let new_plan = create_plan_task(&pool, tenant_id, approval_id, user_id)
        .await
        .expect("request new plan");

    let late_plan =
        save_approval_plan_output(&pool, tenant_id, approval_id, old_plan.id, "late plan").await;
    assert!(matches!(
        late_plan,
        Err(InfraError::Domain(nightly_domain::DomainError::Conflict(_)))
    ));
    save_approval_plan_output(&pool, tenant_id, approval_id, new_plan.id, "new plan")
        .await
        .expect("publish new plan");

    let stale_approval = approve_approval_and_create_task(
        &pool,
        tenant_id,
        approval_id,
        user_id,
        None,
        Some(old_plan.id),
    )
    .await;
    assert!(matches!(
        stale_approval,
        Err(InfraError::Domain(nightly_domain::DomainError::Conflict(_)))
    ));
    let (approved, _) = approve_approval_and_create_task(
        &pool,
        tenant_id,
        approval_id,
        user_id,
        None,
        Some(new_plan.id),
    )
    .await
    .expect("approve the current plan");
    assert_eq!(approved.status, "approved");
    assert_eq!(approved.plan_task_id, Some(new_plan.id));
    assert_eq!(approved.plan_output.as_deref(), Some("new plan"));

    let replaced_after_approval = save_approval_plan_output(
        &pool,
        tenant_id,
        approval_id,
        new_plan.id,
        "unexpected plan",
    )
    .await;
    assert!(matches!(
        replaced_after_approval,
        Err(InfraError::Domain(nightly_domain::DomainError::Conflict(_)))
    ));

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
            ssh_username: None,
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

    let managed_id = Uuid::new_v4();
    let mock_app = Router::new()
        .route("/api2/json/cluster/nextid",get(|| async {Json(serde_json::json!({"data":"205"}))}))
        .route("/api2/json/nodes/datacenter01/lxc/205/config",get(move || async move {
            Json(serde_json::json!({"data":{"description":format!("Nightly managed (resource_id={managed_id})")}}))
        }))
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

    client
        .verify_guest_identity(managed_id, "datacenter01", "lxc", 205, true)
        .await
        .unwrap();
    client
        .verify_guest_identity(managed_id, "datacenter01", "lxc", 205, false)
        .await
        .unwrap();
    assert!(
        client
            .verify_guest_identity(Uuid::new_v4(), "datacenter01", "lxc", 205, false)
            .await
            .is_err()
    );
    assert!(
        client
            .verify_guest_identity(managed_id, "other-node", "lxc", 205, false)
            .await
            .is_err()
    );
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

#[tokio::test]
async fn creation_and_resize_compete_for_the_same_tenant_capacity() {
    use nightly_infrastructure::db::resources::{
        ProposeActionParams, ProposeCreateResourceParams, get_resource, mark_resource_provisioned,
        mark_resource_state, propose_create_resource, propose_resource_action,
    };
    let pool = setup_test_pool().await;
    let tenant_id = create_test_tenant(&pool, "resize").await;
    sqlx::query("INSERT INTO quota_policies (scope_type,scope_id,tenant_id,max_cpu_cores,max_memory_mib,max_storage_gib,max_vms,max_lxcs) VALUES ('tenant',$1,$1,3,8192,100,10,10)")
        .bind(tenant_id).execute(&pool).await.unwrap();
    let first = create_project(&pool, tenant_id, "first", "First", "", None)
        .await
        .unwrap();
    let second = create_project(&pool, tenant_id, "second", "Second", "", None)
        .await
        .unwrap();
    let mut create = ProposeCreateResourceParams {
        tenant_id,
        project_id: first.id,
        requested_by_user_id: None,
        requested_by_actor: "test".into(),
        app_env: "development".into(),
        resource_type: ResourceType::Lxc,
        hostname: "existing".into(),
        node: "local".into(),
        template: "local:vztmpl/test.tar.xz".into(),
        os_type: "alpine".into(),
        storage_pool: "local".into(),
        bridge: "vmbr1".into(),
        ipv4_cidr: Some("192.0.2.16/24".into()),
        ssh_public_key: Some("ssh-ed25519 test-fixture".into()),
        ssh_username: None,
        cpu_cores: 1,
        memory_mib: 512,
        storage_gib: 8,
        existing_cluster_vmids: (200..450).collect(),
    };
    let existing = propose_create_resource(&pool, create.clone())
        .await
        .unwrap();
    let resource_id = existing.resource.id;
    mark_resource_provisioned(
        &pool,
        tenant_id,
        resource_id,
        existing.approval.reservation_id,
        1,
        512,
        8,
    )
    .await
    .unwrap();
    mark_resource_state(&pool, tenant_id, resource_id, "stopped", "stopped", None)
        .await
        .unwrap();
    let resize = ProposeActionParams {
        tenant_id,
        resource_id,
        requested_by_user_id: None,
        requested_by_actor: "test".into(),
        action: "resize".into(),
        new_cpu_cores: Some(3),
        new_memory_mib: None,
        new_storage_gib: None,
    };
    create.project_id = second.id;
    create.hostname = "new".into();
    create.cpu_cores = 2;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM tenants WHERE id=$1 FOR UPDATE")
        .bind(tenant_id)
        .execute(&mut *lock)
        .await
        .unwrap();
    let mut resize_request = Box::pin(propose_resource_action(&pool, resize.clone()));
    let mut create_request = Box::pin(propose_create_resource(&pool, create));
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut resize_request)
            .await
            .is_err()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut create_request)
            .await
            .is_err()
    );
    lock.commit().await.unwrap();
    let (resize_result, create_result) = tokio::join!(resize_request, create_request);
    let preview = match (resize_result, create_result) {
        (Ok(approval), Err(InfraError::Policy(PolicyError::QuotaExceeded { .. }))) => approval,
        (Err(InfraError::Policy(PolicyError::QuotaExceeded { .. })), Ok(_)) => {
            let mut unchanged = resize.clone();
            unchanged.new_cpu_cores = None;
            propose_resource_action(&pool, unchanged).await.unwrap()
        }
        _ => panic!("exactly one operation must reserve the last two vCPUs"),
    };
    assert!(matches!(
        propose_resource_action(&pool, resize).await,
        Err(InfraError::Domain(nightly_domain::DomainError::Conflict(_)))
    ));
    let reserved: i64 = sqlx::query_scalar(
        "SELECT SUM(delta_cpu_cores)::bigint FROM quota_reservations WHERE tenant_id=$1 AND status='active'",
    )
    .bind(tenant_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(reserved, 2);
    assert_eq!(
        preview.normalized_params["ssh_public_key"],
        "ssh-ed25519 test-fixture"
    );
    assert_eq!(preview.normalized_params["ipv4_cidr"], "192.0.2.16/24");
    assert_eq!(preview.normalized_params["bridge"], "vmbr1");
    mark_resource_provisioned(
        &pool,
        tenant_id,
        resource_id,
        preview.reservation_id,
        preview.normalized_params["cpu_cores"].as_i64().unwrap() as i32,
        512,
        8,
    )
    .await
    .unwrap();
    assert_eq!(
        get_resource(&pool, tenant_id, resource_id)
            .await
            .unwrap()
            .unwrap()
            .observed_state,
        "stopped"
    );
}

#[tokio::test]
async fn project_access_is_limited_to_owner_or_explicit_tenant_membership() {
    use nightly_domain::{AuthContext, Role};
    use nightly_infrastructure::db::{
        projects::ProjectScope,
        tasks::{create_task, list_tasks},
    };
    let pool = setup_test_pool().await;
    let tenant = create_test_tenant(&pool, "member").await;
    let other = create_test_tenant(&pool, "outside").await;
    let subject = Uuid::new_v4().to_string();
    let user:Uuid=sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,'Test') RETURNING id")
        .bind(subject).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,'user')")
        .bind(tenant)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    let owned = create_project(&pool, tenant, "mine", "Mine", "", Some(user))
        .await
        .unwrap();
    let shared = create_project(&pool, tenant, "shared", "Shared", "", None)
        .await
        .unwrap();
    let private = create_project(&pool, tenant, "private", "Private", "", None)
        .await
        .unwrap();
    let foreign = create_project(&pool, other, "foreign", "Foreign", "", None)
        .await
        .unwrap();
    let grant = "INSERT INTO project_memberships(tenant_id,user_id,project_id) VALUES ($1,$2,$3)";
    sqlx::query(grant)
        .bind(tenant)
        .bind(user)
        .bind(shared.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        sqlx::query(grant)
            .bind(tenant)
            .bind(user)
            .bind(foreign.id)
            .execute(&pool)
            .await
            .is_err()
    );
    let auth = AuthContext {
        user_id: user,
        tenant_id: tenant,
        role: Role::User,
        email: String::new(),
        display_name: String::new(),
        tenant_slug: String::new(),
        tenant_name: String::new(),
        session_id: Uuid::new_v4(),
        csrf_token: String::new(),
    };
    use nightly_infrastructure::db::projects::set_project_membership;
    assert!(
        set_project_membership(&pool, &auth, private.id, user, true)
            .await
            .is_err()
    );
    let mut admin = auth.clone();
    admin.role = Role::Admin;
    set_project_membership(&pool, &admin, shared.id, user, false)
        .await
        .unwrap();
    set_project_membership(&pool, &admin, shared.id, user, true)
        .await
        .unwrap();
    assert!(
        set_project_membership(&pool, &admin, foreign.id, user, true)
            .await
            .is_err()
    );
    let scope = ProjectScope::load(&pool, &auth).await.unwrap();
    assert!(scope.allows(Some(owned.id)) && scope.allows(Some(shared.id)));
    assert!(
        !scope.allows(Some(private.id)) && !scope.allows(Some(foreign.id)) && !scope.allows(None)
    );
    for pid in [shared.id, private.id] {
        create_task(
            &pool,
            tenant,
            Some(pid),
            Some(user),
            "test",
            &Uuid::new_v4().to_string(),
            &serde_json::json!({}),
        )
        .await
        .unwrap();
    }
    let visible = list_tasks(&pool, tenant, scope.project_ids(), 1)
        .await
        .unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].project_id, Some(shared.id));
    sqlx::query(
        "DELETE FROM project_memberships WHERE tenant_id=$1 AND user_id=$2 AND project_id=$3",
    )
    .bind(tenant)
    .bind(user)
    .bind(shared.id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        !ProjectScope::load(&pool, &auth)
            .await
            .unwrap()
            .allows(Some(shared.id))
    );
}

#[tokio::test]
async fn cluster_reconciliation_marks_externally_deleted_guest_and_populates_lxc_ipv4() {
    use nightly_infrastructure::db::resources::{get_resource, reconcile_resources_with_cluster};

    let mock_app = Router::new()
        .route(
            "/api2/json/version",
            get(|| async { Json(serde_json::json!({ "data": { "version": "9.2.3" } })) }),
        )
        .route(
            "/api2/json/cluster/status",
            get(|| async {
                Json(serde_json::json!({
                    "data": [
                        { "type": "cluster", "name": "nite-cluster", "quorate": 1 },
                        { "type": "node", "name": "datacenter01", "online": 1, "ip": "10.77.0.1" }
                    ]
                }))
            }),
        )
        .route(
            "/api2/json/cluster/resources",
            get(|| async {
                Json(serde_json::json!({
                    "data": [
                        { "type": "node", "node": "datacenter01", "status": "online", "cpu": 0.1, "maxcpu": 8, "mem": 1024, "maxmem": 8192, "uptime": 1000 },
                        { "type": "lxc", "vmid": 9205, "name": "live-lxc", "node": "datacenter01", "status": "running", "cpu": 0.02, "maxcpu": 1, "mem": 100, "maxmem": 512, "maxdisk": 8589934592_i64 }
                    ]
                }))
            }),
        )
        .route(
            "/api2/json/nodes/datacenter01/lxc/9205/interfaces",
            get(|| async {
                Json(serde_json::json!({
                    "data": [
                        {
                            "name": "lo",
                            "inet": "127.0.0.1/8",
                            "ip-addresses": [{ "ip-address": "127.0.0.1", "ip-address-type": "inet" }]
                        },
                        {
                            "name": "eth0",
                            "inet": "10.77.1.206/16",
                            "ip-addresses": [{ "ip-address": "10.77.1.206", "ip-address-type": "inet" }]
                        }
                    ]
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let client = ProxmoxReadOnlyClient::new(ProxmoxConfig {
        urls: vec![Url::parse(&format!("http://{addr}")).unwrap()],
        api_token_id: Some("nightly-ro@pve!inv".to_string()),
        api_token_secret: Some(SecretString::from("fake-secret".to_string())),
        ca_cert_path: None,
        insecure_skip_tls_verify: false,
        timeout: Duration::from_secs(3),
        app_env: "development".to_string(),
    })
    .unwrap();

    let pool = setup_test_pool().await;
    let tenant = create_test_tenant(&pool, "sync").await;
    let project = create_project(&pool, tenant, "sync-proj", "Sync", "", None)
        .await
        .unwrap();

    // Remove any leftover synthetic VMIDs from prior runs before inserting unique high IDs.
    let vm_res_id = Uuid::new_v4();
    let lxc_res_id = Uuid::new_v4();
    sqlx::query("DELETE FROM vmid_allocations WHERE vmid IN (9106, 9205)")
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query(
        "INSERT INTO resources (id, tenant_id, project_id, name, resource_type, vmid, node, template, desired_state, observed_state, ipv4_address)
         VALUES ($1, $2, $3, 'vm-teste', 'vm', 9106, 'datacenter01', 'local:iso/debian.iso', 'failed', 'failed', 'dhcp')",
    )
    .bind(vm_res_id)
    .bind(tenant)
    .bind(project.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO vmid_allocations (vmid, resource_type, tenant_id, resource_id, status)
         VALUES (9106, 'vm', $1, $2, 'reserved')",
    )
    .bind(tenant)
    .bind(vm_res_id)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO resources (id, tenant_id, project_id, name, resource_type, vmid, node, template, desired_state, observed_state, ipv4_address)
         VALUES ($1, $2, $3, 'live-lxc', 'lxc', 9205, 'datacenter01', 'local:vztmpl/debian.tar.zst', 'running', 'running', 'dhcp')",
    )
    .bind(lxc_res_id)
    .bind(tenant)
    .bind(project.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO vmid_allocations (vmid, resource_type, tenant_id, resource_id, status)
         VALUES (9205, 'lxc', $1, $2, 'allocated')",
    )
    .bind(tenant)
    .bind(lxc_res_id)
    .execute(&pool)
    .await
    .unwrap();

    let overview = client.refresh().await;
    let updated = reconcile_resources_with_cluster(&pool, &client, &overview, tenant)
        .await
        .unwrap();
    assert!(updated >= 2);

    let vm_after = get_resource(&pool, tenant, vm_res_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(vm_after.observed_state, "deleted");
    let vm_alloc_status: String =
        sqlx::query_scalar("SELECT status FROM vmid_allocations WHERE vmid = 9106")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(vm_alloc_status, "released");

    let lxc_after = get_resource(&pool, tenant, lxc_res_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lxc_after.observed_state, "running");
    assert_eq!(lxc_after.ipv4_address.as_deref(), Some("10.77.1.206"));

    sqlx::query("DELETE FROM vmid_allocations WHERE vmid IN (9106, 9205)")
        .execute(&pool)
        .await
        .unwrap();
    srv.abort();
}

#[tokio::test]
async fn mcp_token_is_hashed_downscoped_rotated_revoked_and_expires() {
    use nightly_domain::{AuthContext, Role};
    use nightly_infrastructure::db::{auth::hash_session_token, mcp, projects::ProjectScope};
    let pool = setup_test_pool().await;
    let tenant = create_test_tenant(&pool, "mcp").await;
    let user: Uuid = sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,$1) RETURNING id")
        .bind(format!("mcp-{}@unijorge.com.br", Uuid::new_v4())).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,'admin')")
        .bind(tenant)
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    let auth = AuthContext {
        user_id: user,
        tenant_id: tenant,
        role: Role::Admin,
        email: "test@unijorge.com.br".into(),
        display_name: "Test".into(),
        tenant_slug: "test".into(),
        tenant_name: "Test".into(),
        session_id: Uuid::new_v4(),
        csrf_token: "".into(),
    };
    let mine = create_project(&pool, tenant, "mine", "Mine", "", Some(user))
        .await
        .unwrap();
    let student_b: Uuid = sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,$1) RETURNING id")
        .bind(format!("mcp-b-{}@unijorge.com.br", Uuid::new_v4())).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,'user')")
        .bind(tenant)
        .bind(student_b)
        .execute(&pool)
        .await
        .unwrap();
    let foreign = create_project(&pool, tenant, "foreign", "Foreign", "", Some(student_b))
        .await
        .unwrap();
    let student_b_auth = AuthContext {
        user_id: student_b,
        role: Role::User,
        ..auth.clone()
    };
    let (student_b_token, _) = mcp::issue_scoped(&pool, &student_b_auth, true)
        .await
        .unwrap();
    let (student_b_resolved, _) = mcp::resolve_scoped(&pool, &student_b_token, false)
        .await
        .unwrap()
        .unwrap();
    let student_b_scope = ProjectScope::load(&pool, &student_b_resolved)
        .await
        .unwrap();
    assert!(student_b_scope.allows(Some(foreign.id)));
    assert!(!student_b_scope.allows(Some(mine.id)));
    let (token, _) = mcp::issue(&pool, &auth).await.unwrap();
    let stored: String =
        sqlx::query_scalar("SELECT token_hash FROM mcp_read_tokens WHERE user_id=$1")
            .bind(user)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(stored, token);
    assert_eq!(stored, hash_session_token(&token));
    let resolved = mcp::resolve(&pool, &token, false).await.unwrap().unwrap();
    assert_eq!(resolved.role, Role::User);
    assert!(
        !mcp::resolve_scoped(&pool, &token, false)
            .await
            .unwrap()
            .unwrap()
            .1
    );
    let scope = ProjectScope::load(&pool, &resolved).await.unwrap();
    assert!(scope.allows(Some(mine.id)));
    assert!(!scope.allows(Some(foreign.id)));
    let (proposal_token, _) = mcp::issue_scoped(&pool, &auth, true).await.unwrap();
    let (proposal_auth, can_propose) = mcp::resolve_scoped(&pool, &proposal_token, false)
        .await
        .unwrap()
        .unwrap();
    assert!(can_propose);
    assert_eq!(proposal_auth.role, Role::User);
    let proposal_scope = ProjectScope::load(&pool, &proposal_auth).await.unwrap();
    assert!(proposal_scope.allows(Some(mine.id)));
    assert!(!proposal_scope.allows(Some(foreign.id)));
    assert!(mcp::resolve(&pool, &token, false).await.unwrap().is_none());
    let (next, _) = mcp::issue(&pool, &auth).await.unwrap();
    assert!(
        mcp::resolve(&pool, &proposal_token, false)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !mcp::resolve_scoped(&pool, &next, false)
            .await
            .unwrap()
            .unwrap()
            .1
    );
    assert!(mcp::resolve(&pool, &token, false).await.unwrap().is_none());
    assert!(mcp::resolve(&pool, &next, false).await.unwrap().is_some());
    sqlx::query("UPDATE mcp_read_tokens SET expires_at=NOW()-INTERVAL '1 second' WHERE user_id=$1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    assert!(mcp::resolve(&pool, &next, false).await.unwrap().is_none());
    let (next, _) = mcp::issue(&pool, &auth).await.unwrap();
    mcp::revoke(&pool, &auth).await.unwrap();
    assert!(mcp::resolve(&pool, &next, false).await.unwrap().is_none());
    let (next, _) = mcp::issue(&pool, &auth).await.unwrap();
    sqlx::query("UPDATE users SET status='disabled' WHERE id=$1")
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    assert!(mcp::resolve(&pool, &next, false).await.unwrap().is_none());
    assert!(mcp::issue(&pool, &auth).await.is_err());
}

#[tokio::test]
async fn mcp_pairing_requires_browser_approval_is_one_time_and_isolated() {
    use nightly_domain::Role;
    use nightly_infrastructure::db::{
        auth::{create_session, hash_session_token, resolve_session, set_tenant_user_status},
        mcp, mcp_pair as pair,
        projects::ProjectScope,
    };
    let pool = setup_test_pool().await;
    let tenant = create_test_tenant(&pool, "mcp-pair").await;
    let mut accounts = Vec::new();
    for role in ["admin", "user"] {
        let email = format!("pair-{}@unijorge.com.br", Uuid::new_v4());
        let user:Uuid=sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,$1) RETURNING id")
            .bind(email).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,$3)")
            .bind(tenant)
            .bind(user)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        let session = create_session(&pool, user, tenant, 1, None, None)
            .await
            .unwrap();
        accounts.push(
            resolve_session(&pool, &session.raw_token, false)
                .await
                .unwrap()
                .unwrap(),
        );
    }
    let a = &accounts[0];
    let b = &accounts[1];
    let pa = create_project(&pool, tenant, "pair-a", "A", "", Some(a.user_id))
        .await
        .unwrap();
    let pb = create_project(&pool, tenant, "pair-b", "B", "", Some(b.user_id))
        .await
        .unwrap();
    let (manual, _) = mcp::issue(&pool, a).await.unwrap();
    let request = pair::start(&pool, "Test AI", "read").await.unwrap();
    assert_ne!(request.browser_code, request.device_code);
    assert!(matches!(
        pair::poll(&pool, &request.browser_code, false, true)
            .await
            .unwrap(),
        pair::Poll::Expired
    ));
    assert!(matches!(
        pair::poll(&pool, &request.device_code, false, true)
            .await
            .unwrap(),
        pair::Poll::Pending
    ));
    assert!(matches!(
        pair::poll(&pool, &request.device_code, false, true)
            .await
            .unwrap(),
        pair::Poll::SlowDown
    ));
    assert!(
        pair::approve(&pool, &request.browser_code, a, true)
            .await
            .unwrap()
    );
    assert!(
        !pair::approve(&pool, &request.browser_code, b, true)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE mcp_pair_requests SET last_polled_at=NULL WHERE device_hash=$1")
        .bind(hash_session_token(&request.device_code))
        .execute(&pool)
        .await
        .unwrap();
    let pair::Poll::Issued { token, scope, .. } =
        pair::poll(&pool, &request.device_code, false, true)
            .await
            .unwrap()
    else {
        panic!("credential not issued")
    };
    assert_eq!(scope, "read");
    assert!(matches!(
        pair::poll(&pool, &request.device_code, false, true)
            .await
            .unwrap(),
        pair::Poll::Expired
    ));
    let (auth, propose) = pair::resolve(&pool, &token, false).await.unwrap().unwrap();
    assert!(!propose);
    assert_eq!(auth.role, Role::User);
    assert_eq!(auth.user_id, a.user_id);
    let scope = ProjectScope::load(&pool, &auth).await.unwrap();
    assert!(scope.allows(Some(pa.id)));
    assert!(!scope.allows(Some(pb.id)));
    let grants = pair::list(&pool, a).await.unwrap();
    assert_eq!(grants.len(), 1);
    assert!(pair::list(&pool, b).await.unwrap().is_empty());
    let stored: String = sqlx::query_scalar("SELECT token_hash FROM mcp_pair_grants WHERE id=$1")
        .bind(grants[0].id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, hash_session_token(&token));
    assert!(!pair::revoke(&pool, b, grants[0].id).await.unwrap());
    assert!(pair::revoke(&pool, a, grants[0].id).await.unwrap());
    assert!(pair::resolve(&pool, &token, false).await.unwrap().is_none());
    assert!(mcp::resolve(&pool, &manual, false).await.unwrap().is_some());

    let proposal = pair::start(&pool, "Test AI write", "propose")
        .await
        .unwrap();
    assert!(
        !pair::approve(&pool, &proposal.browser_code, b, false)
            .await
            .unwrap()
    );
    assert!(
        pair::approve(&pool, &proposal.browser_code, b, true)
            .await
            .unwrap()
    );
    let pair::Poll::Issued { token, .. } = pair::poll(&pool, &proposal.device_code, false, true)
        .await
        .unwrap()
    else {
        panic!("proposal token not issued")
    };
    assert!(
        pair::resolve(&pool, &token, false)
            .await
            .unwrap()
            .unwrap()
            .1
    );
    set_tenant_user_status(&pool, tenant, b.user_id, false, "", a.user_id)
        .await
        .unwrap();
    assert!(pair::resolve(&pool, &token, false).await.unwrap().is_none());
    set_tenant_user_status(&pool, tenant, b.user_id, true, "", a.user_id)
        .await
        .unwrap();
    assert!(pair::resolve(&pool, &token, false).await.unwrap().is_none());

    let expired = pair::start(&pool, "Expired", "read").await.unwrap();
    sqlx::query(
        "UPDATE mcp_pair_requests SET expires_at=NOW()-interval '1 second' WHERE device_hash=$1",
    )
    .bind(hash_session_token(&expired.device_code))
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        !pair::approve(&pool, &expired.browser_code, a, true)
            .await
            .unwrap()
    );
    assert!(matches!(
        pair::poll(&pool, &expired.device_code, false, true)
            .await
            .unwrap(),
        pair::Poll::Expired
    ));
}

#[tokio::test]
async fn cluster_pairing_requires_explicit_admin_consent_and_external_approval() {
    use nightly_domain::Role;
    use nightly_infrastructure::{
        db::{
            approvals,
            auth::{create_session, resolve_session, set_tenant_user_role},
            external_guests as external, mcp_pair as pair,
        },
        proxmox_lifecycle::ExternalGuestTarget,
    };
    let pool = setup_test_pool().await;
    let tenant = db::ensure_bootstrap_state(&pool).await.unwrap();
    let mut accounts = Vec::new();
    // Two admins permit demotion without violating last-admin protection.
    for role in ["admin", "admin", "user"] {
        let email = format!("cluster-test-{}@unijorge.com.br", Uuid::new_v4());
        let user:Uuid=sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,$1) RETURNING id")
            .bind(email).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,$3)")
            .bind(tenant)
            .bind(user)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        let session = create_session(&pool, user, tenant, 1, None, None)
            .await
            .unwrap();
        accounts.push(
            resolve_session(&pool, &session.raw_token, false)
                .await
                .unwrap()
                .unwrap(),
        );
    }
    let admin = &accounts[0];
    let approver = &accounts[1];
    let student = &accounts[2];
    let request = pair::start(&pool, "Cluster AI", "cluster_propose")
        .await
        .unwrap();
    assert!(
        !pair::approve(&pool, &request.browser_code, student, true)
            .await
            .unwrap()
    );
    assert!(
        !pair::approve(&pool, &request.browser_code, admin, false)
            .await
            .unwrap()
    );
    assert!(
        pair::approve(&pool, &request.browser_code, admin, true)
            .await
            .unwrap()
    );
    let pair::Poll::Issued { token, .. } = pair::poll(&pool, &request.device_code, false, true)
        .await
        .unwrap()
    else {
        panic!("no cluster grant")
    };
    let (auth, proposals) = pair::resolve(&pool, &token, false).await.unwrap().unwrap();
    assert!(proposals && pair::can_access_cluster(&auth));
    let read_request = pair::start(&pool, "Cluster read AI", "cluster_read")
        .await
        .unwrap();
    assert!(
        !pair::approve(&pool, &read_request.browser_code, student, false)
            .await
            .unwrap()
    );
    assert!(
        pair::approve(&pool, &read_request.browser_code, admin, false)
            .await
            .unwrap()
    );
    let pair::Poll::Issued {
        token: read_token, ..
    } = pair::poll(&pool, &read_request.device_code, false, false)
        .await
        .unwrap()
    else {
        panic!("no cluster read grant")
    };
    let (read_auth, read_proposals) = pair::resolve(&pool, &read_token, false)
        .await
        .unwrap()
        .unwrap();
    assert!(pair::can_access_cluster(&read_auth) && !read_proposals);
    let ordinary = pair::start(&pool, "Ordinary AI", "read").await.unwrap();
    assert!(
        pair::approve(&pool, &ordinary.browser_code, admin, true)
            .await
            .unwrap()
    );
    let pair::Poll::Issued {
        token: ordinary_token,
        ..
    } = pair::poll(&pool, &ordinary.device_code, false, true)
        .await
        .unwrap()
    else {
        panic!("no ordinary grant")
    };
    let ordinary_auth = pair::resolve(&pool, &ordinary_token, false)
        .await
        .unwrap()
        .unwrap()
        .0;
    assert_eq!(ordinary_auth.role, Role::User);

    let target = ExternalGuestTarget {
        vmid: 800_000 + (Uuid::new_v4().as_u128() % 100_000) as i32,
        node: "test-node".into(),
        resource_type: "vm".into(),
        name: "test-guest".into(),
        digest: "a".repeat(40),
    };
    assert!(
        external::propose(&pool, &ordinary_auth, external::START, &target)
            .await
            .is_err()
    );
    assert!(
        external::propose(&pool, student, external::START, &target)
            .await
            .is_err()
    );
    let pending = external::propose(&pool, &auth, external::START, &target)
        .await
        .unwrap();
    assert_eq!(pending.status, "pending");
    assert!(
        pending.project_id.is_none()
            && pending.resource_id.is_none()
            && pending.reservation_id.is_none()
    );
    assert!(
        external::propose(&pool, &auth, external::RESTART, &target)
            .await
            .is_err()
    );
    assert!(
        approvals::create_plan_task(&pool, tenant, pending.id, approver.user_id)
            .await
            .is_err()
    );
    assert!(
        approvals::approve_approval_and_create_task(
            &pool,
            tenant,
            pending.id,
            student.user_id,
            None,
            None
        )
        .await
        .is_err()
    );
    let (_, task) = approvals::approve_approval_and_create_task(
        &pool,
        tenant,
        pending.id,
        approver.user_id,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(task.status, "queued");
    assert!(task.project_id.is_none());
    // Role revocation also removes cluster grants, without expanding/reviving them.
    set_tenant_user_role(
        &pool,
        tenant,
        admin.user_id,
        Role::User,
        "",
        approver.user_id,
    )
    .await
    .unwrap();
    assert!(pair::resolve(&pool, &token, false).await.unwrap().is_none());
    assert!(
        pair::resolve(&pool, &read_token, false)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        pair::resolve(&pool, &ordinary_token, false)
            .await
            .unwrap()
            .is_some()
    );
    set_tenant_user_role(
        &pool,
        tenant,
        admin.user_id,
        Role::Admin,
        "",
        approver.user_id,
    )
    .await
    .unwrap();
    assert!(pair::resolve(&pool, &token, false).await.unwrap().is_none());
}

#[tokio::test]
async fn external_guest_power_rechecks_identity_against_mock_proxmox() {
    use axum::routing::post;
    use nightly_infrastructure::{ProxmoxProvisionClient, ProxmoxProvisionConfig};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    let changed = Arc::new(AtomicBool::new(false));
    let posts = Arc::new(AtomicUsize::new(0));
    let changed_clone = changed.clone();
    let posts_clone = posts.clone();
    let mock=Router::new()
        .route("/api2/json/version",get(|| async {Json(serde_json::json!({"data":{"version":"9.0"}}))}))
        .route("/api2/json/cluster/status",get(|| async {Json(serde_json::json!({"data":[{"type":"cluster","name":"test","quorate":1},{"type":"node","name":"node-1","online":1}]}))}))
        .route("/api2/json/cluster/resources",get(|| async {Json(serde_json::json!({"data":[{"type":"qemu","vmid":500,"name":"external-vm","node":"node-1","status":"stopped"},{"type":"lxc","vmid":501,"name":"external-lxc","node":"node-1","status":"running"}]}))}))
        .route("/api2/json/nodes/node-1/qemu/500/config",get(move || {
            let changed=changed_clone.clone();
            async move {Json(serde_json::json!({"data":{"name":"external-vm","digest":if changed.load(Ordering::SeqCst) {"b".repeat(40)} else {"a".repeat(40)}}}))}
        }))
        .route("/api2/json/nodes/node-1/qemu/500/status/start",post(move || {
            let posts=posts_clone.clone();
            async move {posts.fetch_add(1,Ordering::SeqCst);Json(serde_json::json!({"data":"UPID:mock"}))}
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let endpoint = format!("http://{addr}");
    let read = ProxmoxReadOnlyClient::new(ProxmoxConfig {
        urls: vec![Url::parse(&endpoint).unwrap()],
        api_token_id: Some("test@pve!ro".into()),
        api_token_secret: Some(SecretString::from("mock".to_string())),
        ca_cert_path: None,
        insecure_skip_tls_verify: false,
        timeout: Duration::from_secs(3),
        app_env: "development".into(),
    })
    .unwrap();
    let write = ProxmoxProvisionClient::new(
        ProxmoxProvisionConfig::with_token_for_endpoint(
            &endpoint,
            "test@pve!write",
            "mock",
            Duration::from_secs(3),
        )
        .unwrap(),
    )
    .unwrap();
    let overview = read.refresh().await;
    assert!(
        matches!(overview.status, ClusterConnectionStatus::Connected),
        "{:?}",
        overview.message
    );
    assert_eq!(overview.guests.len(), 2);
    assert!(
        overview
            .guests
            .iter()
            .any(|g| g.resource_type == "vm" && g.status == "stopped")
    );
    let target = read
        .external_guest_target("node-1", "vm", 500)
        .await
        .unwrap();
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    assert!(
        read.external_guest_target("other-node", "vm", 500)
            .await
            .is_err()
    );
    changed.store(true, Ordering::SeqCst);
    assert!(
        write
            .external_guest_power_action(&target, "start")
            .await
            .is_err()
    );
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    changed.store(false, Ordering::SeqCst);
    assert!(
        write
            .external_guest_power_action(&target, "start")
            .await
            .is_ok()
    );
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn mcp_oauth_codes_and_grants_are_bound_rotated_and_revocable() {
    use nightly_domain::Role;
    use nightly_infrastructure::db::{auth::hash_session_token, mcp_oauth as oauth};
    let pool = setup_test_pool().await;
    let tenant = create_test_tenant(&pool, "mcp-oauth").await;
    let mut users = Vec::new();
    for role in ["admin", "user"] {
        let email = format!("oauth-{}@unijorge.com.br", Uuid::new_v4());
        let id: Uuid = sqlx::query_scalar("INSERT INTO users (issuer,subject,email,display_name) VALUES ('test',$1,$1,$1) RETURNING id")
            .bind(&email).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO tenant_memberships (tenant_id,user_id,role) VALUES ($1,$2,$3)")
            .bind(tenant)
            .bind(id)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        users.push(id);
    }
    let client = "nightly-chatgpt";
    let redirect = "https://chatgpt.com/connector_platform_oauth_redirect";
    let resource = "https://nightly.nite.tec.br/mcp";
    let browser = Uuid::new_v4().to_string();
    let mut flow = oauth::Flow {
        request: oauth::AuthorizationRequest {
            client_id: client.into(),
            redirect_uri: redirect.into(),
            resource: resource.into(),
            state: "state".into(),
            challenge: "challenge".into(),
            scope: "mcp:read offline_access".into(),
        },
        user_id: Some(users[0]),
        tenant_id: Some(tenant),
        browser_hash: Some(hash_session_token(&browser)),
        entra_nonce: None,
        entra_verifier: None,
    };
    let consent = Uuid::new_v4().to_string();
    oauth::store_flow(&pool, "consent", &consent, &flow, 60)
        .await
        .unwrap();
    assert!(
        oauth::take_flow(&pool, "consent", &consent, "wrong")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        oauth::flow_rejection_reason(&pool, "consent", &consent, "wrong").await,
        "flow_cookie_mismatch"
    );
    assert!(
        oauth::take_flow(&pool, "consent", &consent, &browser)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        oauth::take_flow(&pool, "consent", &consent, &browser)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        oauth::flow_rejection_reason(&pool, "consent", &consent, &browser).await,
        "flow_missing_or_consumed"
    );
    flow.browser_hash = None;
    let code = Uuid::new_v4().to_string();
    oauth::store_flow(&pool, "code", &code, &flow, 120)
        .await
        .unwrap();
    for (c, r, audience, pkce) in [
        ("other", redirect, resource, "challenge"),
        (client, "wrong", resource, "challenge"),
        (client, redirect, "wrong", "challenge"),
        (client, redirect, resource, "wrong"),
    ] {
        assert!(
            oauth::exchange(&pool, &code, c, r, audience, pkce)
                .await
                .unwrap()
                .is_none()
        );
    }
    let issued = oauth::exchange(&pool, &code, client, redirect, resource, "challenge")
        .await
        .unwrap()
        .unwrap();
    assert!(
        oauth::exchange(&pool, &code, client, redirect, resource, "challenge")
            .await
            .unwrap()
            .is_none()
    );
    let auth = oauth::resolve(&pool, &issued.access_token, client, resource)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(auth.user_id, users[0]);
    assert_eq!(auth.role, Role::User);
    assert!(
        oauth::resolve(&pool, &issued.access_token, client, "wrong")
            .await
            .unwrap()
            .is_none()
    );
    let hash: String = sqlx::query_scalar("SELECT access_hash FROM mcp_oauth_grants WHERE id=$1")
        .bind(auth.session_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(hash, hash_session_token(&issued.access_token));
    let mut other = auth.clone();
    other.user_id = users[1];
    assert!(oauth::connections(&pool, &other).await.unwrap().is_empty());
    oauth::revoke(&pool, &other, auth.session_id).await.unwrap();
    assert!(
        oauth::resolve(&pool, &issued.access_token, client, resource)
            .await
            .unwrap()
            .is_some()
    );
    let refresh = issued.refresh_token.unwrap();
    let next = oauth::refresh(&pool, &refresh, client, resource)
        .await
        .unwrap()
        .unwrap();
    assert!(
        oauth::resolve(&pool, &issued.access_token, client, resource)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        oauth::resolve(&pool, &next.access_token, client, resource)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        oauth::refresh(&pool, &refresh, client, resource)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        oauth::resolve(&pool, &next.access_token, client, resource)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        oauth::refresh(&pool, &next.refresh_token.unwrap(), client, resource)
            .await
            .unwrap()
            .is_none()
    );
    let code = Uuid::new_v4().to_string();
    oauth::store_flow(&pool, "code", &code, &flow, 120)
        .await
        .unwrap();
    let grant = oauth::exchange(&pool, &code, client, redirect, resource, "challenge")
        .await
        .unwrap()
        .unwrap();
    let auth = oauth::resolve(&pool, &grant.access_token, client, resource)
        .await
        .unwrap()
        .unwrap();
    sqlx::query(
        "UPDATE mcp_oauth_grants SET access_expires_at=NOW()-INTERVAL '1 second' WHERE id=$1",
    )
    .bind(auth.session_id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        oauth::resolve(&pool, &grant.access_token, client, resource)
            .await
            .unwrap()
            .is_none()
    );
    let grant = oauth::refresh(&pool, &grant.refresh_token.unwrap(), client, resource)
        .await
        .unwrap()
        .unwrap();
    oauth::revoke(&pool, &auth, auth.session_id).await.unwrap();
    assert!(
        oauth::resolve(&pool, &grant.access_token, client, resource)
            .await
            .unwrap()
            .is_none()
    );
    let code = Uuid::new_v4().to_string();
    oauth::store_flow(&pool, "code", &code, &flow, 120)
        .await
        .unwrap();
    let grant = oauth::exchange(&pool, &code, client, redirect, resource, "challenge")
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE users SET status='disabled' WHERE id=$1")
        .bind(users[0])
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        oauth::resolve(&pool, &grant.access_token, client, resource)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        oauth::refresh(&pool, &grant.refresh_token.unwrap(), client, resource)
            .await
            .unwrap()
            .is_none()
    );
}
