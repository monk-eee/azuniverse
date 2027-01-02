//! Starting the shared services: data directory, CA, issuer, admin API and listeners.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use azuniverse_clock::{Clock, SystemClock, TestClock};
use azuniverse_discovery::{
    EndpointEntry, IdentityEnvironment, ServiceAnnouncement, ServiceRegistry,
};
use azuniverse_faults::{Faults, SavedRules};
use azuniverse_identity::{
    ClientPolicy, IssuerConfig, LocalIssuer, MANAGED_IDENTITY_PATH, ManagedIdentityConfig, Secret,
    SigningKey,
};
use azuniverse_runtime::{
    Admin, AdminAccess, AdminAuth, HealthRegistry, Readiness, RuntimeConfig, Shutdown,
    StatusFields, TestClockRoutes, bind_admin, exec, serve_arty,
};
use azuniverse_trace::{Redactor, RequestLog};
use ohno::{AppError, IntoAppError as _};
use serde::{Deserialize, Serialize};
use serde_json::Map;
use tokio::net::TcpListener;

use crate::{admin_api, ca, cli::HostArgs, observe, storage_auth::AccountKey};

pub(crate) const PRODUCT: &str = "azuniverse";
const TOKEN_TTL: Duration = Duration::from_secs(3_600);
const IDENTITY_KEY_NAME: &str = "identity-key.p8";

/// Host-level state restored by a checkpoint.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Checkpoint {
    pub clock: Option<ClockSnapshot>,
    pub faults: Option<SavedRules>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct ClockSnapshot {
    pub unix_ms: i64,
    pub offset_ms: i64,
    pub frozen: bool,
}

/// State shared by the admin API and the identity listener.
pub struct HostState {
    pub listener_ports: Vec<u16>,
    pub admin_loopback: bool,
    pub clock: Option<TestClock>,
    /// The time the host serves: the test clock when enabled, else the system clock.
    pub now: Arc<dyn Clock>,
    pub faults: Option<Faults>,
    pub requests: RequestLog,
    pub registry: ServiceRegistry,
    pub checkpoints: Mutex<BTreeMap<String, Checkpoint>>,
    pub checkpoint_capacity: usize,
    pub identity_env: Option<IdentityEnvironment>,
    pub ca_bundle: String,
    /// The data directory whose ID map the admin API lists and purges.
    pub id_map_location: std::path::PathBuf,
    pub storage_key: AccountKey,
    /// The host's token issuer, when it runs.
    pub issuer: Option<Arc<LocalIssuer>>,
    /// The products `up` started, by name.
    pub launched: Mutex<BTreeSet<String>>,
}

impl HostState {
    /// Whether `up` started the product registered as `name`.
    pub fn started_by_up(&self, name: &str) -> bool {
        self.launched
            .lock()
            .is_ok_and(|launched| launched.contains(&name.to_ascii_lowercase()))
    }
}

/// The running shared services.
pub struct Running {
    pub workbench: Option<SocketAddr>,
    pub admin_url: String,
    pub identity_url: Option<String>,
    /// The `iss` value of the host's tokens, when the issuer runs.
    pub token_issuer: Option<String>,
    pub location: Option<std::path::PathBuf>,
    /// The admin token, and the file it is in.
    pub admin_auth: AdminAuth,
    pub shutdown: Shutdown,
    servers: Vec<exec::JoinHandle<io::Result<()>>>,
    data: ca::DataDir,
    state: Arc<HostState>,
}

impl Running {
    /// The host's data directory: `--location`, or a private temporary one with `--in-memory`.
    pub fn data_path(&self) -> &std::path::Path {
        &self.data.path
    }

    /// Records that `up` started the product `name`.
    pub fn record_launch(&self, name: &str) {
        if let Ok(mut launched) = self.state.launched.lock() {
            launched.insert(name.to_ascii_lowercase());
        }
    }

    /// Stops the listeners and waits for in-flight requests to finish.
    ///
    /// # Errors
    ///
    /// Returns the first server error.
    pub async fn finish(self) -> Result<(), AppError> {
        self.shutdown.trigger();
        let mut result = Ok(());
        for server in self.servers {
            let outcome = server
                .await
                .into_app_err("a listener task failed")
                .and_then(|served| served.into_app_err("a listener failed"));
            if result.is_ok() {
                result = outcome;
            }
        }
        result
    }
}

/// Validates options, prepares state and starts the admin and identity listeners.
///
/// # Errors
///
/// Fails for unsafe options, unusable data directories or bind errors.
pub async fn start(
    config: &RuntimeConfig,
    args: &HostArgs,
    account_key: AccountKey,
) -> Result<Running, AppError> {
    if config.seed.is_some() {
        return Err(ohno::app_err!(
            "the host has no seed file; pass --seed to products instead"
        ));
    }
    config
        .require_admin_bind_choice("the Azuniverse host")
        .into_app_err("the admin address is undecided")?;
    let ui_routes = ui_routes(config.admin_addr, args)?;
    if args.workbench_listen.is_some()
        && (ui_routes.is_none() || !config.admin_addr.ip().is_loopback())
    {
        return Err(ohno::app_err!(
            "--workbench-listen requires the UI and loopback admin"
        ));
    }
    let identity_addr = SocketAddr::new(config.bind, args.identity_port);
    if !args.no_identity && !config.bind.is_loopback() {
        return Err(ohno::app_err!(
            "the local token issuer accepts any client and needs a loopback --bind; \
             pass --no-identity to run without it"
        ));
    }
    let location = config.location.clone();
    let identity_enabled = !args.no_identity;
    let token_config = config.clone();
    let (data, ca_bundle, key, admin_auth) = exec::spawn_blocking(move || {
        let (data, ca_bundle, key) = prepare_data(location.as_deref(), identity_enabled)?;
        let auth = token_config
            .load_admin_token()
            .into_app_err("could not load the admin API token")?;
        Ok::<_, AppError>((data, ca_bundle, key, auth))
    })
    .await
    .into_app_err("data directory preparation stopped")??;

    let test_clock = config.test_clock.to_clock();
    let clock: Arc<dyn Clock> = match &test_clock {
        Some(clock) => Arc::new(clock.clone()),
        None => Arc::new(SystemClock),
    };
    let faults = config
        .fault_injection
        .then(|| Faults::new(config.fault_seed.unwrap_or(0)));

    let admin_listener = bind_admin(config.admin_addr)
        .await
        .into_app_err_with(|| format!("could not bind the admin port {}", config.admin_addr))?;
    let admin_addr = admin_listener.local_addr()?;
    config.log_admin_address(admin_addr);
    let admin_url = format!("http://{admin_addr}");
    let mut listener_ports = vec![admin_addr.port()];
    let workbench = match args.workbench_listen {
        Some(addr) => Some(
            TcpListener::bind(addr)
                .await
                .into_app_err_with(|| format!("could not bind the Workbench listener {addr}"))?,
        ),
        None => None,
    };
    let workbench_addr = workbench
        .as_ref()
        .map(TcpListener::local_addr)
        .transpose()?;
    if let Some(addr) = workbench_addr {
        listener_ports.push(addr.port());
    }
    let identity_listener = match key {
        Some(_) => Some(
            TcpListener::bind(identity_addr)
                .await
                .into_app_err_with(|| {
                    format!("could not bind the identity port {identity_addr}")
                })?,
        ),
        None => None,
    };
    let identity_url = match &identity_listener {
        Some(listener) => Some(format!("http://{}", listener.local_addr()?)),
        None => None,
    };

    let managed = match (&identity_url, args.managed_identity) {
        (Some(_), true) => Some(ManagedIdentityConfig {
            header_secret: Secret::generate()
                .into_app_err("could not generate the identity header")?,
            client_id: "azuniverse-managed-identity".to_owned(),
            object_id: "00000000-0000-0000-0000-00000000a201".to_owned(),
            roles: Vec::new(),
        }),
        (None, true) => return Err(ohno::app_err!("--managed-identity needs the token issuer")),
        _ => None,
    };
    let identity_env = match (&identity_url, &managed) {
        (Some(url), Some(managed)) => Some(
            IdentityEnvironment::new(
                format!("{url}{MANAGED_IDENTITY_PATH}"),
                managed.header_secret.expose(),
            )
            .into_app_err("invalid managed-identity environment")?,
        ),
        _ => None,
    };
    let redactor = Redactor::new(
        managed
            .iter()
            .map(|managed| managed.header_secret.expose().as_bytes())
            .chain([admin_auth.token().expose().as_bytes()]),
    );
    let requests = RequestLog::new(args.request_capacity, redactor).into_app_err("request log")?;

    let registry = ServiceRegistry::new();
    let mut announcement = ServiceAnnouncement {
        name: PRODUCT.to_owned(),
        admin_url: admin_url.clone(),
        endpoints: Vec::new(),
        connection_strings: Vec::new(),
        admin_token: None,
    };
    if let (Some(url), Some(listener)) = (&identity_url, &identity_listener) {
        let port = listener.local_addr()?.port();
        listener_ports.push(port);
        announcement.endpoints.push(EndpointEntry {
            name: "identity".to_owned(),
            url: url.clone(),
            port,
        });
    }
    registry
        .register(announcement)
        .into_app_err("could not register the host in discovery")?;

    let issuer = match (key, &identity_url) {
        (Some(key), Some(url)) => Some(Arc::new(LocalIssuer::new(
            key,
            IssuerConfig {
                base_url: url.clone(),
                tenant: args.tenant.clone(),
                token_ttl: TOKEN_TTL,
                clients: ClientPolicy::AnyClient,
                managed_identity: managed,
            },
            Arc::clone(&clock),
        ))),
        _ => None,
    };
    let token_issuer = issuer.as_ref().map(|issuer| issuer.issuer());
    let state = Arc::new(HostState {
        listener_ports,
        admin_loopback: config.admin_addr.ip().is_loopback(),
        clock: test_clock,
        now: Arc::clone(&clock),
        faults,
        requests,
        registry,
        checkpoints: Mutex::new(BTreeMap::new()),
        checkpoint_capacity: args.checkpoint_capacity,
        identity_env,
        ca_bundle: ca_bundle.display().to_string(),
        id_map_location: data.path.clone(),
        storage_key: account_key,
        issuer: issuer.clone(),
        launched: Mutex::new(BTreeSet::new()),
    });

    let shutdown = Shutdown::new();
    let health = HealthRegistry::new();
    let readiness = Readiness::new();
    let mut servers = Vec::new();
    let mut launch = |name, listener, app| {
        let stop = shutdown.clone();
        servers.push(exec::spawn(async move {
            serve_arty(listener, app, stop).await;
            Ok(())
        }));
        health.register_bound(name);
    };

    if let (Some(listener), Some(issuer)) = (identity_listener, issuer) {
        let app = issuer.router().layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            observe::identity,
        ));
        launch("identity", listener, app);
    }

    let fields = status_fields(&state, identity_url.clone(), ui_routes.is_some());
    let router = |access: AdminAccess| {
        let clock_routes = TestClockRoutes::new(
            config.test_clock,
            state.clock.clone(),
            access.clone(),
            admin_auth.clone(),
        );
        let routes = admin_api::router(Arc::clone(&state), clock_routes);
        let admin = Admin::new(PRODUCT, env!("CARGO_PKG_VERSION"), admin_auth.clone());
        let admin_router = admin
            .with_health(health.clone())
            .with_readiness(readiness.clone())
            .with_clock(Arc::clone(&clock))
            .with_status_fields(Arc::clone(&fields))
            .with_routes(routes)
            .with_access(access.clone())
            .into_router(&admin_url);
        match &ui_routes {
            Some(ui) => admin_router.merge(access.protect(ui.clone())),
            None => admin_router,
        }
    };
    if let Some(listener) = workbench {
        // Container forwarding changes the browser port. Never inherit extra admin names.
        let browser =
            router(AdminAccess::new()).layer(axum::middleware::from_fn(crate::workbench::guard));
        launch("workbench", listener, browser);
    }
    let native = AdminAccess::new()
        .allow_hosts(args.access.allow_admin_host.clone())
        .require_port(admin_addr.port())
        .for_listener(admin_addr);
    launch("admin", admin_listener, router(native));
    readiness.set_ready(true);

    Ok(Running {
        workbench: workbench_addr,
        admin_url,
        identity_url,
        token_issuer,
        location: config.location.clone(),
        admin_auth,
        shutdown,
        servers,
        data,
        state,
    })
}

type Prepared = (ca::DataDir, std::path::PathBuf, Option<SigningKey>);

fn prepare_data(location: Option<&std::path::Path>, identity: bool) -> Result<Prepared, AppError> {
    let data = ca::DataDir::open(location)?;
    let ca_bundle = ca::prepare(&data.path)?;
    let key = if !identity {
        None
    } else if location.is_some() {
        Some(
            SigningKey::load_or_generate(&data.path.join(IDENTITY_KEY_NAME))
                .into_app_err("could not load the identity signing key")?,
        )
    } else {
        Some(
            SigningKey::generate()
                .into_app_err("could not generate a signing key")?
                .0,
        )
    };
    Ok((data, ca_bundle, key))
}

#[cfg(feature = "ui")]
fn ui_routes(admin: SocketAddr, args: &HostArgs) -> Result<Option<axum::Router>, AppError> {
    if args.no_ui {
        return Ok(None);
    }
    let options = azuniverse_ui::UiOptions {
        allow_remote: args.ui_allow_remote,
    };
    azuniverse_ui::router(admin, options)
        .map(Some)
        .map_err(|error| ohno::app_err!("{error}; or pass --no-ui"))
}

#[cfg(not(feature = "ui"))]
fn ui_routes(_admin: SocketAddr, _args: &HostArgs) -> Result<Option<axum::Router>, AppError> {
    Ok(None)
}

fn status_fields(state: &Arc<HostState>, identity_url: Option<String>, ui: bool) -> StatusFields {
    let state = Arc::clone(state);
    Arc::new(move || {
        let mut fields = Map::new();
        fields.insert("identity_url".into(), identity_url.clone().into());
        fields.insert("ca_certificate".into(), state.ca_bundle.clone().into());
        fields.insert("ui".into(), ui.into());
        fields.insert("test_clock".into(), state.clock.is_some().into());
        fields.insert("fault_injection".into(), state.faults.is_some().into());
        fields.insert(
            "managed_identity".into(),
            state.identity_env.is_some().into(),
        );
        fields
    })
}
