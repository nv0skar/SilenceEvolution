// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

//!
//! The Silence's app context.
//! In order to manage Silence's app hot-reloading, a global application context is needed in order
//! to sync the Silence project's files and Waveless' runtime context.
//! The main use of this API is for Silence's internal executors. As an example, let's visualize
//! the inner workings of `NewEndpoint`, the internal endpoint that adds new user's endpoints:
//! `NewEndpoint` is defined at path `/api/manage/admin/endpoint` with the POST method, and set to capture
//! all request's params, enabling the handler to manage any arbitrary params, thus the endpoint
//! does not require to be tied with the actual endpoint schema definition (dynamic parameters).
//! The workflow is the following:
//! 1. Deserializes the JSON serialized request into `silence::endpoint::UserEndpoint`.
//! 2. Converts the `silence::endpoint::Endpoint` definition back to `waveless_commons::endpoint::Endpoint`.
//! 3. Acquires `waveless_executor::RuntimeCx`, adds the new Waveless' endpoint and rebuilds the router manager.
//! 4. If the previous step succeeded, appends the `silence::endpoint::Endpoint` definition of the endpoint
//! to `silence::AppCx` ― if it failed, there is an equivalent endpoint already loaded, so the new endpoint
//! is not valid.
//! 5. Serializes `CheapVec<silence::endpoint::Endpoint>` back into JSON and saves it into the file.
//!

use crate::*;

use config::*;
use databases::*;
use endpoint::generator::*;

use waveless_sql::generator::mysql::*;

pub type ManyByFile<T> = CheapVec<(Option<PathBuf>, CheapVec<T>)>;

/// Project's folder where user-defined tests are stored.
pub const TESTS_DIR: &str = "tests";

/// Project's folder where user-defined composed tests are stored.
/// NOTE: this folder is inside `TESTS_DIR`, so it is skipped when loading the tests.
pub const COMPOSED_TESTS_DIR: &str = "tests/composed";

/// An auto-generated endpoint and whether it's served.
#[derive(Clone, Serialize, Getters, Debug)]
#[getset(get = "pub")]
pub struct GeneratedEndpoint {
    #[serde(flatten)]
    endpoint: SimpleEndpoint,
    table: Option<CompactString>,
    status: GeneratedEndpointStatus,
    /// The user-defined endpoint that replaces this endpoint.
    replaced_by: Option<CompactString>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum GeneratedEndpointStatus {
    Enabled,
    /// Its id is in `Config::skip_endpoints_ids`.
    Disabled,
    /// Its table is in `Config::skip_discovery_tables`.
    TableDisabled,
    /// A user-defined endpoint has the same route.
    Replaced,
}

#[derive(Constructor, Getters, Debug)]
#[getset(get = "pub")]
pub struct AppCx {
    config: RwLock<Config>,
    #[getset(skip)]
    simple_endpoints_by_file: RwLock<ManyByFile<SimpleEndpoint>>,
    endpoint_tests_by_file: RwLock<ManyByFile<EndpointTest>>,
    composed_tests_by_file: RwLock<ManyByFile<ComposedTest>>,
    workspace_root: PathBuf,
}

impl AppCx {
    pub fn acquire() -> &'static Self {
        APP_CX
            .get()
            .ok_or(eyre!("App's context should have been initialized."))
            .unwrap()
    }

    /// Sets the `APP_CX`'s `OnceLock`. And sets Waveless' runtime context.
    /// NOTE: If app's context is set this method will panic.
    pub async fn set_global_cx(self) -> Result<()> {
        RuntimeCx::from_build(
            self.config()
                .read()
                .await
                .to_owned()
                .into_build(self.build_runtime_endpoints().await?),
        )
        .await?
        .set_cx();

        if !APP_CX.initialized() {
            APP_CX.set(self).unwrap();
        } else {
            panic!("App's context has already been initialized.");
        }

        Ok(())
    }

    /// Loads the Silence's app's settings into the Waveless' runtime context. Used when the runtime context
    /// is already initialized and needs to be mutated.
    /// NOTE: this method requires `waveless_executor::RuntimeCx` to be initialized otherwise it will panic.
    pub async fn set_runtime_config(&self) -> Result<()> {
        let mut runtime_build_guard = RuntimeCx::acquire().build().write().await;

        let virtual_build = self.config().read().await.to_owned().into_build(
            waveless_commons::endpoint::Endpoints::new_unchecked(CheapVec::new()),
        );

        *runtime_build_guard.config_mut() = virtual_build.config().to_owned();
        *runtime_build_guard.executor_mut() = virtual_build.executor().to_owned();
        *runtime_build_guard.databases_checksums_mut() =
            virtual_build.databases_checksums().to_owned();

        Ok(())
    }

    /// Builds the app's context by loading the project
    /// from the workspace's root.
    pub async fn from_workspace() -> Result<Option<Self>> {
        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);

        // Loads project's config.
        let config = match read(workspace_root.join("config.json")).await {
            Ok(file_buffer) => match serde_json::from_slice::<Config>(&file_buffer) {
                Ok(config) => config,
                Err(err) => Err(err).wrap_err("Cannot deserialize the `config.json` file.")?,
            },
            Err(_) => {
                warn!("Cannot find the `config.json` file.");
                return Ok(None);
            }
        };

        // Loads user-defined endpoints (Borrowed from the `waveless_compiler`).
        let endpoints_by_file = Self::load_from_dir::<_, SimpleEndpoint>("endpoints", &[])
            .await?
            .unwrap_or_default();

        // Check whether an endpoint has been auto-generated.
        for (path, endpoints) in &endpoints_by_file {
            for endpoint in endpoints {
                if *endpoint.auto_generated() {
                    bail!(
                        "The endpoint `{}` from file `{}` cannot be marked as auto-generated.",
                        endpoint.id(),
                        path.to_owned().unwrap().display()
                    );
                }
            }
        }

        // Loads user's tests.
        let tests_by_file = Self::load_from_dir::<_, EndpointTest>(TESTS_DIR, &["composed"])
            .await?
            .unwrap_or_default();

        // Loads user's composed tests.
        let composed_tests_by_file =
            Self::load_from_dir::<_, ComposedTest>(COMPOSED_TESTS_DIR, &[])
                .await?
                .unwrap_or_default();

        Ok(Some(Self {
            config: RwLock::new(config),
            simple_endpoints_by_file: RwLock::new(endpoints_by_file),
            endpoint_tests_by_file: RwLock::new(tests_by_file),
            composed_tests_by_file: RwLock::new(composed_tests_by_file),
            workspace_root,
        }))
    }

    /// Syncs the app's config with the runtime build's config and saves current config state to the project's `config.json`.
    pub async fn set_config(&self) -> Result<()> {
        AppCx::acquire().set_runtime_config().await?;

        let config_guard = self.config().read().await;

        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);
        let project_file = workspace_root.join("config.json");

        let content = serde_json::to_string_pretty(&config_guard.to_owned())?;

        write(project_file, content).await?;

        Ok(())
    }

    /// Returns all auto-generated endpoints (including the ones that are not served) with their status.
    pub async fn get_generated_endpoints(&self) -> Result<CheapVec<GeneratedEndpoint>> {
        let config_guard = self.config.read().await;

        if config_guard.databases_conn().is_none() {
            return Ok(CheapVec::new());
        }

        // Internal tables are never discovered.
        let internal_tables = config_guard
            .internal_params()
            .to_owned()
            .map(|internal_params| {
                CheapVec::from_vec(vec![
                    internal_params.users().table().to_owned(),
                    internal_params.roles().to_owned(),
                ])
            })
            .unwrap_or_default();

        let (generated_endpoints, _) = MySQLSchemaDiscovery::new("main".into(), internal_tables)
            .generate(DatabasesManager::acquire().into())
            .await?;

        let user_endpoints = self
            .simple_endpoints_by_file
            .read()
            .await
            .iter()
            .flat_map(|(_, simple_endpoints)| simple_endpoints.to_owned())
            .map(|simple_endpoint| -> Endpoint { simple_endpoint.into() })
            .collect::<CheapVec<Endpoint>>();

        generated_endpoints
            .inner()
            .iter()
            .map(|endpoint| {
                let table = match endpoint.metadata() {
                    Some(MetadataKind::Map(metadata)) => metadata.get("table").cloned(),
                    _ => None,
                };

                let replaced_by = user_endpoints
                    .iter()
                    .find(|user_endpoint| {
                        user_endpoint.execution_target() == endpoint.execution_target()
                    })
                    .map(|user_endpoint| user_endpoint.id().to_owned());

                let status = match (&replaced_by, &table) {
                    (Some(_), _) => GeneratedEndpointStatus::Replaced,
                    (None, Some(table)) if config_guard.skip_discovery_tables().contains(table) => {
                        GeneratedEndpointStatus::TableDisabled
                    }
                    _ if config_guard.skip_endpoints_ids().contains(endpoint.id()) => {
                        GeneratedEndpointStatus::Disabled
                    }
                    _ => GeneratedEndpointStatus::Enabled,
                };

                Ok(GeneratedEndpoint {
                    endpoint: SimpleEndpoint::try_from(endpoint)?,
                    table,
                    status,
                    replaced_by,
                })
            })
            .collect()
    }

    /// Rebuilds the runtime's endpoints (discovering the database's schema again) and the router.
    pub async fn reload_endpoints(&self) -> Result<()> {
        let endpoints = self
            .build_runtime_endpoints()
            .await
            .wrap_err("There was an issue while discovering database's endpoints.")?;

        // Add the endpoints to the runtime context.
        {
            let mut executor_build_guard = RuntimeCx::acquire().build().write().await;
            *executor_build_guard.endpoints_mut() = endpoints;
        }

        // Rebuild the router.
        RuntimeCx::acquire().build_router().await
    }

    /// Serves again an auto-generated endpoint disabled by its id (see `Config::skip_endpoints_ids`).
    pub async fn regenerate_endpoint(&self, id: CompactString) -> Result<()> {
        self.config
            .write()
            .await
            .skip_endpoints_ids_mut()
            .retain(|skipped_id| *skipped_id != id);

        self.set_config().await?;

        self.reload_endpoints().await
    }

    /// Converts the Silence's app's endpoints (`SimpleEndpoint`) into Waveless' endpoints and discovers the database's schema to automatically generate endpoints.
    pub(crate) async fn build_runtime_endpoints(
        &self,
    ) -> Result<waveless_commons::endpoint::Endpoints> {
        // Adds internal endpoints.
        let mut endpoints = APP_INTERNAL_ENDPOINTS.to_owned(); // This can fail, as the endpoints might be invalid

        // Check whether the server is only listening on a loopback address.
        let _config_guard = self.config().read().await;

        match _config_guard.listening_addr() {
            Some(listening_addr) if listening_addr.ip().is_loopback() => {
                info!(
                    "Currently listening on a loopback address ({}), internal endpoints authentication will be disabled.",
                    listening_addr
                );

                // NOTE: only role-restricted endpoints are relaxed, the ones that only require a session
                // (e.g. `Whoami`) still require it, as they cannot work without a user.
                endpoints
                    .inner_mut()
                    .iter_mut()
                    .filter(|endpoint| !endpoint.auth().allowed_roles().is_empty())
                    .for_each(|endpoint| {
                        *endpoint.auth_mut() = AuthBuilder::default()
                            .level(AuthLevel::InjectWhenAvailable)
                            .build()
                            .unwrap();
                    });
            }
            _ => (),
        }

        drop(_config_guard);

        // Guard all internal endpoints against requests forged by other websites (see `internal_endpoints::local_guard`).
        endpoints.inner_mut().iter_mut().for_each(|endpoint| {
            if let ExecutionTarget::Http(http_target) = endpoint.execution_target_mut()
                && let Some(execution_pipeline) = http_target.execution_pipeline_mut().take()
            {
                *http_target.execution_pipeline_mut() =
                    Some(local_guard::LocalGuard::wrap(execution_pipeline));
            }
        });

        // Converts user-defined endpoints.
        let simple_endpoints = self.simple_endpoints_by_file.read().await;

        endpoints.merge(
            waveless_commons::endpoint::Endpoints::new(
                simple_endpoints
                    .iter()
                    .map(|(_, endpoints)| endpoints.to_owned())
                    .flatten()
                    .map(|endpoint| -> waveless_commons::endpoint::Endpoint { endpoint.into() })
                    .collect::<CheapVec<waveless_commons::endpoint::Endpoint>>(),
            )?, // This could fail, as the user's endpoints might be invalid.
        )?;

        // Generate MySQL schema endpoints.
        let config_guard = self.config.read().await;

        if let Some(_) = config_guard.databases_conn() {
            let skip_endpoint_ids = config_guard.skip_endpoints_ids();

            let mysql_discovery = MySQLSchemaDiscovery::new(
                "main".into(),
                config_guard.skip_discovery_tables().to_owned(),
            );

            let (generated_endpoints, _) = mysql_discovery
                .generate(DatabasesManager::acquire().into())
                .await?;

            endpoints.merge(Endpoints::new(
                generated_endpoints
                    .inner()
                    .iter()
                    .cloned()
                    .filter(|endpoint: &Endpoint| !skip_endpoint_ids.contains(endpoint.id())) // won't add endpoints whose id is in `Config::skip_endpoints_ids`.
                    .filter(|endpoint: &Endpoint| {
                        // User-defined endpoints replace the auto-generated endpoints with the same route.
                        match endpoints.inner().iter().find(|_endpoint| {
                            _endpoint.execution_target() == endpoint.execution_target()
                        }) {
                            Some(_endpoint) => {
                                debug!(
                                    "Auto-generated endpoint `{}` replaced by `{}`.",
                                    endpoint.id(),
                                    _endpoint.id()
                                );
                                false
                            }
                            None => true,
                        }
                    })
                    .collect::<CheapVec<Endpoint>>(),
            )?)?;
        }

        Ok(endpoints)
    }

    /// Returns an endpoint given it's id.
    pub async fn get_endpoint(
        &self,
        id: Option<CompactString>,
        route: Option<CompactString>,
        exactly_both: bool,
    ) -> Result<Option<(Option<PathBuf>, SimpleEndpoint)>> {
        for (target_path, endpoints) in self.get_endpoints().await? {
            for endpoint in endpoints {
                if match (id.to_owned(), route.to_owned(), exactly_both) {
                    (Some(id), None, _) => id == endpoint.id(),
                    (None, Some(route), _) => route == endpoint.route(),
                    (Some(id), Some(route), false) => {
                        id == endpoint.id() || route == endpoint.route()
                    }
                    (Some(id), Some(route), true) => {
                        id == endpoint.id() && route == endpoint.route()
                    }
                    _ => false,
                } {
                    return Ok(Some((target_path, endpoint)));
                }
            }
        }

        Ok(None)
    }

    /// Returns the user-defined (`SimpleEndpoint`), the auto-generated and internal endpoints that have been loaded into the app.
    /// NOTE: the internal login endpoint will be injected in this method.
    pub async fn get_endpoints(&self) -> Result<ManyByFile<SimpleEndpoint>> {
        let executor_build_guard = RuntimeCx::acquire().build().read().await;

        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);
        let endpoints_dir = workspace_root.join("endpoints");

        // Get user-defined endpoints by file.
        let mut simple_endpoints_by_file = self
            .simple_endpoints_by_file
            .read()
            .await
            .to_owned()
            .iter()
            .cloned()
            .collect::<ManyByFile<SimpleEndpoint>>();

        // Make paths relative to the project's endpoints folder.
        simple_endpoints_by_file
            .iter_mut()
            .for_each(|(path_buf, _)| {
                if let Some(path) = path_buf.to_owned() {
                    let path = Path::new(&path);
                    *path_buf = Some(
                        path.strip_prefix(endpoints_dir.to_owned())
                            .unwrap_or(path)
                            .to_path_buf(),
                    );
                }
            });

        // Get all the endpoints that have been injected and automatically generated.
        {
            let endpoints = executor_build_guard
                .endpoints()
                .inner()
                .iter()
                .filter(|endpoint| match endpoint.execution_target() {
                    ExecutionTarget::Http(http_target) => *http_target.auto_generated(),
                    ExecutionTarget::Socket(_) => false,
                })
                .cloned()
                .map(|endpoint| endpoint.try_into())
                .collect::<Result<CheapVec<SimpleEndpoint>>>()?;

            simple_endpoints_by_file.push((None, endpoints));
        }

        // Get all Waveless' internal endpoints.
        {
            let endpoints = INTERNAL_ENDPOINTS
                .iter()
                .map(|(_, endpoint)| endpoint)
                .cloned()
                .map(|endpoint| endpoint.try_into())
                .collect::<Result<CheapVec<SimpleEndpoint>>>()?;

            simple_endpoints_by_file.push((None, endpoints));
        }

        Ok(simple_endpoints_by_file)
    }

    /// Add an endpoint that will be loaded into the runtime and saved into the given file.
    /// NOTE: any modification of the endpoint file that hasn't been loaded into the app context will be lost.
    /// Adds a new user-defined endpoint. Auto-generated endpoints with the same route are replaced by it.
    /// Returns the ids of the replaced endpoints.
    pub async fn add_endpoint(
        &self,
        target_path: CompactString,
        endpoint: SimpleEndpoint,
    ) -> Result<CheapVec<CompactString>> {
        if !target_path.ends_with(".json") {
            bail!("Target file doesn't end with `.json`.");
        }

        if *endpoint.auto_generated() {
            bail!("The endpoint cannot be marked as auto-generated.");
        }

        // Add the endpoint to the runtime context.
        let replaced = {
            let mut executor_build_guard = RuntimeCx::acquire().build().write().await;
            let endpoints = executor_build_guard.endpoints_mut();

            let new_endpoint: Endpoint = endpoint.to_owned().into();

            // Replace the auto-generated endpoints with the same route.
            let replaced = Self::replaced_endpoints(endpoints, &new_endpoint);

            endpoints
                .inner_mut()
                .retain(|_endpoint| !replaced.contains(_endpoint.id()));

            endpoints.add(new_endpoint)?; // This can fail, as the endpoint might already exist.

            replaced
        };

        // Rebuild the router.
        RuntimeCx::acquire().build_router().await?;

        // Add the endpoint to the Silence's app context.
        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);

        let endpoints_dir = workspace_root.join("endpoints");

        let mut target_path = PathBuf::from(target_path);

        if !target_path.starts_with(&endpoints_dir) {
            target_path = endpoints_dir.join(target_path)
        };

        {
            let mut simple_endpoints_by_file_guard = self.simple_endpoints_by_file.write().await;

            match simple_endpoints_by_file_guard
                .iter_mut()
                .find(|(opt_file, _)| {
                    opt_file
                        .to_owned()
                        .map(|file| file == target_path)
                        .unwrap_or(false)
                }) {
                Some((_, simple_endpoints)) => {
                    // This flow assumes that the file already exists.
                    simple_endpoints.push(endpoint);
                }
                None => {
                    // While in this flow is not guaranteed that the file nor the directory exists.
                    let endpoints = CheapVec::from_vec(vec![endpoint.to_owned()]);

                    simple_endpoints_by_file_guard.push((Some(target_path.to_owned()), endpoints));
                }
            }
        }

        self.update_file(
            self.simple_endpoints_by_file.read().await,
            Some(target_path),
        )
        .await?;

        Ok(replaced)
    }

    /// Returns the ids of the auto-generated endpoints that would be replaced by the given endpoint (those with the same route).
    fn replaced_endpoints(
        endpoints: &waveless_commons::endpoint::Endpoints,
        new_endpoint: &Endpoint,
    ) -> CheapVec<CompactString> {
        endpoints
            .inner()
            .iter()
            .filter(|endpoint| match endpoint.execution_target() {
                ExecutionTarget::Http(http_target) => {
                    *http_target.auto_generated()
                        && !is_endpoint_internal(endpoint)
                        && endpoint.execution_target() == new_endpoint.execution_target()
                }
                _ => false,
            })
            .map(|endpoint| endpoint.id().to_owned())
            .collect()
    }

    /// Modify endpoint's attributes.
    pub async fn set_endpoint(&self, id: CompactString, patch: SimpleEndpointPatch) -> Result<()> {
        let endpoints = RuntimeCx::acquire()
            .build()
            .write()
            .await
            .endpoints()
            .to_owned();

        let Some(endpoint) = endpoints
            .inner()
            .iter()
            .cloned()
            .find(|endpoint| *endpoint.id() == id)
        else {
            bail!("Couldn't find a loaded endpoint with the id {}", id);
        };

        // Check whether we are trying to modify an internal endpoint.
        if is_endpoint_internal(&endpoint) {
            bail!("Cannot modify an internal endpoint `{}`.", id);
        }

        // Convert endpoint from `waveless_commons::endpoint::Endpoint` back to Silence's `SimpleEndpoint`.
        let mut simple_endpoint = SimpleEndpoint::try_from(&endpoint)?;
        *simple_endpoint.auto_generated_mut() = false;

        // Delete the endpoint.
        let target_path = self
            .delete_endpoint(id)
            .await?
            .map(|target_path| target_path.to_str().unwrap().to_compact_string())
            .unwrap_or("default.json".to_compact_string());

        // Add the new endpoint.
        simple_endpoint.apply(patch);

        match self
            .add_endpoint(target_path.to_owned(), simple_endpoint)
            .await
        {
            Err(err) => {
                // Restore the old endpoint.
                self.add_endpoint(target_path, SimpleEndpoint::try_from(&endpoint)?)
                    .await?;

                Err(err)
            }
            _ => Ok(()),
        }?;

        Ok(())
    }

    /// Delete an endpoint from the runtime and from its file given its id.
    pub async fn delete_endpoint(&self, id: CompactString) -> Result<Option<PathBuf>> {
        let mut build = RuntimeCx::acquire().build().write().await;

        let endpoints = build.endpoints_mut().inner_mut();

        let Some((ix, endpoint)) = endpoints
            .iter()
            .cloned()
            .enumerate()
            .find(|(_, endpoint)| *endpoint.id() == id)
        else {
            bail!("Couldn't find a loaded endpoint with the id {}", id);
        };

        let auto_generated = match endpoint.execution_target() {
            ExecutionTarget::Http(http_target) => *http_target.auto_generated(),
            ExecutionTarget::Socket(_) => false,
        };

        // Check whether an internal endpoint is being removed.
        if is_endpoint_internal(&endpoint) {
            bail!("Cannot remove internal endpoint `{}`.", id);
        };

        // Remove the endpoint from the runtime context.
        let _ = endpoints.remove(ix);

        let mut target_path = None;

        // If the endpoint is auto-generated, the specific endpoint id will be skipped in subsequent endpoint discoveries.
        // Beware that by definition, the whole table isn't skipped only that specific endpoint.
        // Otherwise, if the endpoint is user-generated remove the endpoint from it's definition file.
        if auto_generated {
            let mut _config_guard = Self::acquire().config().write().await;
            _config_guard
                .skip_endpoints_ids_mut()
                .push(endpoint.id().to_owned());
        } else {
            // Find the simple endpoint and remove it.
            let mut simple_endpoint_by_files =
                Self::acquire().simple_endpoints_by_file.write().await;

            if let Some((ix, _target_path, endpoints)) = simple_endpoint_by_files
                .iter_mut()
                .map(|(target_path, endpoints)| (target_path.to_owned(), endpoints))
                .map(|(target_path, endpoint)| {
                    let ix = endpoint.iter().position(|endpoint| *endpoint.id() == id)?;

                    Some((ix, target_path, endpoint))
                })
                .filter(|val| val.is_some())
                .flatten()
                .next()
            {
                target_path = _target_path;

                endpoints.remove(ix);
            }

            if let Some(target_path) = target_path.to_owned() {
                self.update_file(simple_endpoint_by_files.downgrade(), Some(target_path))
                    .await?;
            }
        }

        drop(build); // drop the lock to be able to write to the runtime build.

        // Rebuild the runtime's router. The schema is discovered again for user-defined endpoints,
        // as they might have replaced auto-generated endpoints.
        match auto_generated {
            true => RuntimeCx::acquire().build_router().await?,
            false => self.reload_endpoints().await?,
        }

        // If the endpoint was auto-generated it means that the app's config has been modified,
        // we have to set the config (cannot be done before because the lock is held by `build`).
        if auto_generated {
            AppCx::acquire().set_config().await?;
        }

        Ok(target_path)
    }

    /// Returns an endpoint test given it's id.
    pub async fn get_test(
        &self,
        name: CompactString,
    ) -> Result<Option<(Option<PathBuf>, EndpointTest)>> {
        for (target_path, endpoint_tests) in self.get_tests().await? {
            for endpoint_test in endpoint_tests {
                if endpoint_test.name() == name {
                    return Ok(Some((target_path, endpoint_test)));
                }
            }
        }

        Ok(None)
    }

    /// Returns user-defined tests.
    pub async fn get_tests(&self) -> Result<ManyByFile<EndpointTest>> {
        let mut endpoint_tests_by_file = self.endpoint_tests_by_file.read().await.to_owned();

        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);
        let tests_dir = workspace_root.join(TESTS_DIR);

        // Make paths relative to the project's endpoints folder.
        endpoint_tests_by_file.iter_mut().for_each(|(path_buf, _)| {
            if let Some(path) = path_buf.to_owned() {
                let path = Path::new(&path);
                *path_buf = Some(
                    path.strip_prefix(tests_dir.to_owned())
                        .unwrap_or(path)
                        .to_path_buf(),
                );
            }
        });

        Ok(endpoint_tests_by_file)
    }

    pub async fn add_test(
        &self,
        target_path: CompactString,
        endpoint_test: EndpointTest,
    ) -> Result<()> {
        if !target_path.ends_with(".json") {
            bail!("Target file doesn't end with `.json`.");
        }

        // Check whether a test with the same name exists.
        if self
            .get_test(endpoint_test.name().to_owned())
            .await?
            .is_some()
        {
            bail!(
                "A test with the name `{}` already exists.",
                endpoint_test.name()
            )
        };

        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);

        let tests_dir = workspace_root.join(TESTS_DIR);

        let mut target_path = PathBuf::from(target_path);

        if !target_path.starts_with(&tests_dir) {
            target_path = tests_dir.join(target_path)
        };

        {
            let mut endpoint_tests_by_file_guard = self.endpoint_tests_by_file.write().await;

            match endpoint_tests_by_file_guard
                .iter_mut()
                .find(|(opt_file, _)| {
                    opt_file
                        .to_owned()
                        .map(|file| file == target_path)
                        .unwrap_or(false)
                }) {
                Some((_, endpoint_tests)) => {
                    // This flow assumes that the file already exists.
                    endpoint_tests.push(endpoint_test);
                }
                None => {
                    // While in this flow is not guaranteed that the file nor the directory exists.
                    let endpoint_tests = CheapVec::from_vec(vec![endpoint_test.to_owned()]);

                    endpoint_tests_by_file_guard
                        .push((Some(target_path.to_owned()), endpoint_tests));
                }
            }
        }

        self.update_file(self.endpoint_tests_by_file.read().await, Some(target_path))
            .await?;

        Ok(())
    }

    pub async fn set_test(&self, name: CompactString, patch: EndpointTestPatch) -> Result<()> {
        let Some(mut endpoint_test) = self
            .endpoint_tests_by_file
            .read()
            .await
            .iter()
            .cloned()
            .flat_map(|(_, endpoint_tests)| endpoint_tests)
            .find(|endpoint_test| *endpoint_test.name() == name)
        else {
            bail!("Couldn't find a test with the id {}", name);
        };

        // Delete the test.
        let target_path = self.delete_test(name).await?;

        // Add the new endpoint.
        endpoint_test.apply(patch);

        self.add_test(
            target_path
                .map(|target_path| target_path.to_str().unwrap().to_compact_string())
                .unwrap_or("default.json".to_compact_string()),
            endpoint_test,
        )
        .await?;

        Ok(())
    }

    pub async fn delete_test(&self, name: CompactString) -> Result<Option<PathBuf>> {
        let mut endpoint_tests_guard = self.endpoint_tests_by_file.write().await;

        let Some((ix, target_path, endpoint_tests)) = endpoint_tests_guard
            .iter_mut()
            .map(|(target_path, endpoint_tests)| (target_path.to_owned(), endpoint_tests))
            .map(|(target_path, endpoint_tests)| {
                let ix = endpoint_tests
                    .iter()
                    .position(|endpoint_test| *endpoint_test.name() == name)?;

                Some((ix, target_path, endpoint_tests))
            })
            .filter(|val| val.is_some())
            .flatten()
            .next()
        else {
            bail!("Couldn't find a test with the id {}", name);
        };

        endpoint_tests.remove(ix);

        if let Some(target_path) = target_path.to_owned() {
            self.update_file(endpoint_tests_guard.downgrade(), Some(target_path))
                .await?;
        }

        Ok(target_path)
    }

    /// Returns a composed test given it's name.
    pub async fn get_composed_test(
        &self,
        name: CompactString,
    ) -> Result<Option<(Option<PathBuf>, ComposedTest)>> {
        for (target_path, composed_tests) in self.get_composed_tests().await? {
            for composed_test in composed_tests {
                if composed_test.name() == name {
                    return Ok(Some((target_path, composed_test)));
                }
            }
        }

        Ok(None)
    }

    /// Returns user-defined composed tests.
    pub async fn get_composed_tests(&self) -> Result<ManyByFile<ComposedTest>> {
        let mut composed_tests_by_file = self.composed_tests_by_file.read().await.to_owned();

        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);
        let composed_tests_dir = workspace_root.join(COMPOSED_TESTS_DIR);

        // Make paths relative to the project's composed tests folder.
        composed_tests_by_file.iter_mut().for_each(|(path_buf, _)| {
            if let Some(path) = path_buf.to_owned() {
                let path = Path::new(&path);
                *path_buf = Some(
                    path.strip_prefix(composed_tests_dir.to_owned())
                        .unwrap_or(path)
                        .to_path_buf(),
                );
            }
        });

        Ok(composed_tests_by_file)
    }

    pub async fn add_composed_test(
        &self,
        target_path: CompactString,
        composed_test: ComposedTest,
    ) -> Result<()> {
        composed_test.validate()?;

        if !target_path.ends_with(".json") {
            bail!("Target file doesn't end with `.json`.");
        }

        // Check whether a composed test with the same name exists.
        if self
            .get_composed_test(composed_test.name().to_owned())
            .await?
            .is_some()
        {
            bail!(
                "A composed test with the name `{}` already exists.",
                composed_test.name()
            )
        };

        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);

        let composed_tests_dir = workspace_root.join(COMPOSED_TESTS_DIR);

        let mut target_path = PathBuf::from(target_path);

        if !target_path.starts_with(&composed_tests_dir) {
            target_path = composed_tests_dir.join(target_path)
        };

        {
            let mut composed_tests_by_file_guard = self.composed_tests_by_file.write().await;

            match composed_tests_by_file_guard
                .iter_mut()
                .find(|(opt_file, _)| {
                    opt_file
                        .to_owned()
                        .map(|file| file == target_path)
                        .unwrap_or(false)
                }) {
                Some((_, composed_tests)) => {
                    // This flow assumes that the file already exists.
                    composed_tests.push(composed_test);
                }
                None => {
                    // While in this flow is not guaranteed that the file nor the directory exists.
                    let composed_tests = CheapVec::from_vec(vec![composed_test.to_owned()]);

                    composed_tests_by_file_guard
                        .push((Some(target_path.to_owned()), composed_tests));
                }
            }
        }

        self.update_file(self.composed_tests_by_file.read().await, Some(target_path))
            .await?;

        Ok(())
    }

    pub async fn set_composed_test(
        &self,
        name: CompactString,
        patch: ComposedTestPatch,
    ) -> Result<()> {
        let Some(mut composed_test) = self
            .composed_tests_by_file
            .read()
            .await
            .iter()
            .cloned()
            .flat_map(|(_, composed_tests)| composed_tests)
            .find(|composed_test| *composed_test.name() == name)
        else {
            bail!("Couldn't find a composed test with the name {}", name);
        };

        // Delete the composed test.
        let target_path = self.delete_composed_test(name).await?;

        // Add the new composed test.
        composed_test.apply(patch);

        self.add_composed_test(
            target_path
                .map(|target_path| target_path.to_str().unwrap().to_compact_string())
                .unwrap_or("default.json".to_compact_string()),
            composed_test,
        )
        .await?;

        Ok(())
    }

    pub async fn delete_composed_test(&self, name: CompactString) -> Result<Option<PathBuf>> {
        let mut composed_tests_guard = self.composed_tests_by_file.write().await;

        let Some((ix, target_path, composed_tests)) = composed_tests_guard
            .iter_mut()
            .map(|(target_path, composed_tests)| (target_path.to_owned(), composed_tests))
            .map(|(target_path, composed_tests)| {
                let ix = composed_tests
                    .iter()
                    .position(|composed_test| *composed_test.name() == name)?;

                Some((ix, target_path, composed_tests))
            })
            .filter(|val| val.is_some())
            .flatten()
            .next()
        else {
            bail!("Couldn't find a composed test with the name {}", name);
        };

        composed_tests.remove(ix);

        if let Some(target_path) = target_path.to_owned() {
            self.update_file(composed_tests_guard.downgrade(), Some(target_path))
                .await?;
        }

        Ok(target_path)
    }

    /// Loads all simple type files from a given project's folder (Borrowed from the `waveless_compiler`).
    /// NOTE: the `exclude` subfolders (relative to the given folder) are skipped.
    async fn load_from_dir<P: AsRef<Path>, T: Clone + DeserializeOwned + Debug + Send + Sync>(
        dir: P,
        exclude: &[&str],
    ) -> Result<Option<ManyByFile<T>>> {
        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);

        let target_dir = workspace_root.join(dir);

        if let Ok(target_dir_exists) = try_exists(&target_dir).await {
            match target_dir_exists {
                true => {
                    let mut generic_buff = ManyByFile::<T>::new();

                    generic_buff.append(
                        &mut Self::walk_dirs::<T>(
                            target_dir.to_owned(),
                            exclude.iter().map(|dir| target_dir.join(dir)).collect(),
                        )
                        .await?
                        .iter()
                        .cloned()
                        .map(|(path, endpoints)| (Some(path), endpoints))
                        .collect::<CheapVec<_>>(),
                    );

                    debug!("Deserialized: {:#?}", generic_buff);

                    Ok(Some(generic_buff))
                }
                false => {
                    warn!(
                        "Directory (`{}`) cannot be found. Omitting...",
                        target_dir.display()
                    );

                    Ok(None)
                }
            }
        } else {
            error!(
                "Cannot read directory (`{}`). Are you sure you have permissions?",
                target_dir.display()
            );
            Ok(None)
        }
    }

    /// Updates the contents of a simple type file from the app's context. This method explicitly skips
    /// data without a defined path (which means that it has been added at runtime and not meant to be saved).
    /// NOTE: if a `target_path` is given it will only update the data of that file.
    async fn update_file<'a, T: Clone + Serialize + Send + Sync>(
        &self,
        read_guard: RwLockReadGuard<'a, ManyByFile<T>>,
        target_path: Option<PathBuf>,
    ) -> Result<()> {
        let workspace_root = get_workspace_root("config.json").unwrap_or(current_dir()?);

        match target_path {
            Some(target_path) => {
                // Update only a specific file.

                // Check whether the file path is relative to the project.
                if !target_path.starts_with(&workspace_root) {
                    bail!(
                        "File's path (`{}`) is outside the current project's dir.",
                        target_path.display()
                    )
                };

                // Create all path's subdirectories if needed.
                create_dir_all(target_path.parent().unwrap()).await?;

                match read_guard.iter().find(|(opt_file, _)| {
                    opt_file
                        .to_owned()
                        .map(|file| file == *target_path)
                        .unwrap_or(false)
                }) {
                    Some((_, generic_buff)) => {
                        let content = serde_json::to_string_pretty(&generic_buff)?;

                        write(target_path, content).await?;

                        Ok(())
                    }
                    None => Err(eyre!(
                        "Target path does not exist in the current app context."
                    )),
                }
            }
            None => {
                // Update all files.
                for (target_path, generic_buff) in read_guard.iter() {
                    if let Some(target_path) = target_path {
                        // Check whether the file path is relative to the project.
                        if !target_path.starts_with(&workspace_root) {
                            bail!(
                                "File's path (`{}`) is outside the current project's dir.",
                                target_path.display()
                            )
                        };

                        // Create all path's subdirectories if needed.
                        create_dir_all(target_path.parent().unwrap()).await?;

                        let content = serde_json::to_string_pretty(&generic_buff)?;

                        write(target_path, content).await?;
                    }
                }
                Ok(())
            }
        }
    }

    /// Recursively walk and deserialize files through all subfolders in the given project's folder.
    /// NOTE: the `exclude` folders are skipped.
    fn walk_dirs<T: Clone + DeserializeOwned + Send + Sync>(
        dir: PathBuf,
        exclude: CheapVec<PathBuf>,
    ) -> BoxFuture<'static, Result<CheapVec<(PathBuf, CheapVec<T>)>>> {
        Box::pin(async move {
            let mut des_buff = CheapVec::<(PathBuf, CheapVec<T>)>::new();

            if let Ok(mut dir) = read_dir(dir).await {
                while let Ok(Some(file_entry)) = dir.next_entry().await {
                    let entry_metadata = file_entry.metadata().await?;
                    match entry_metadata.is_dir() {
                        true if exclude.contains(&file_entry.path()) => debug!(
                            "Skipping directory `{}` as it's excluded.",
                            file_entry.path().display()
                        ),
                        true => {
                            // Recurse into that directory.
                            match Self::walk_dirs(file_entry.path(), exclude.to_owned()).await {
                                Ok(inner_des) => des_buff.append(&mut inner_des.to_owned()),
                                Err(err) => return Err(err),
                            }
                        }
                        false
                            if file_entry
                                .file_name()
                                .to_str()
                                .map(|val| val.ends_with(".json"))
                                .unwrap_or(false) =>
                        {
                            match read(file_entry.path()).await {
                                Ok(file_buffer) => {
                                    match serde_json::from_slice::<CheapVec<T>>(&file_buffer) {
                                        Ok(des) => des_buff.push((file_entry.path(), des)),
                                        Err(err) => {
                                            Err(err).wrap_err(format!(
                                                "Cannot deserialize file `{}`.",
                                                file_entry.file_name().display(),
                                            ))?;
                                        }
                                    };
                                }
                                Err(err) => {
                                    Err(err).wrap_err(format!(
                                        "Cannot open the file `{}`.",
                                        file_entry.file_name().display(),
                                    ))?;
                                }
                            }
                        }
                        _ => debug!(
                            "Skipping file `{}` as it doesn't end with `.json`.",
                            file_entry.file_name().display()
                        ),
                    }
                }
            }

            Ok(des_buff)
        })
    }
}
