// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

//!
//! Pulls the project's templates (e.g. the web front-end) from their GitHub repositories without git,
//! like a `git pull --rebase`: the template's changes since the last pull are applied over the project's
//! files, keeping the user's changes.
//!
//! The last pulled version of each template is kept in `.silence/templates/{name}/` as the merge base,
//! so every file is merged in three ways (base, project and remote):
//! - Files the user didn't change (project == base) are replaced by the remote ones (or removed).
//! - Files the template didn't change (remote == base) keep the user's changes.
//! - Files changed by both are merged line by line, with conflict markers where the changes overlap.
//!

use crate::*;

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Component;

use http_body_util::{Empty, Limited};
use hyper::{client::conn::http1, header};
use hyper_util::rt::TokioIo;
use tokio::{
    fs::{remove_dir, remove_dir_all, remove_file},
    net::TcpStream,
    task::spawn_blocking,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{self, pki_types::ServerName},
};

/// Folder where the last pulled version of each template is kept.
const TEMPLATES_BASE_DIR: &str = ".silence/templates";

/// Pulled version of each template.
const TEMPLATES_LOCK: &str = ".silence/templates.lock";

/// Maximum size of a response (e.g. a template's archive).
const MAX_RESPONSE_SIZE: usize = 64 * 1024 * 1024;

/// Maximum redirects followed by a request.
const MAX_REDIRECTS: usize = 5;

/// TLS connector trusting Mozilla's root certificates.
static TLS_CONNECTOR: LazyLock<TlsConnector> = LazyLock::new(|| {
    TlsConnector::from(Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("The default TLS versions are supported.")
        .with_root_certificates(rustls::RootCertStore::from_iter(
            webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
        ))
        .with_no_client_auth(),
    ))
});

/// Pulls the latest tag (or the default branch if there are no tags).
const LATEST: &str = "latest";

/// Files by their path, relative to the project's root.
type Files = BTreeMap<PathBuf, Vec<u8>>;

/// A template repository.
#[derive(Clone, PartialEq, Constructor, Serialize, Deserialize, Getters, Debug)]
#[getset(get = "pub")]
pub struct Template {
    /// Its last pulled version is kept in `.silence/templates/{name}/`.
    name: CompactString,

    /// GitHub repository (`owner/repo`).
    repo: CompactString,

    /// Git tag to pull, or `latest`.
    #[serde(default = "Template::latest")]
    version: CompactString,

    /// Folders (or files) of the repository that are pulled, the rest is ignored.
    paths: CheapVec<CompactString>,
}

impl Template {
    fn latest() -> CompactString {
        LATEST.into()
    }

    /// The IISSI-2 templates (see `https://github.com/IISSI-US`).
    /// NOTE: the IISSI-2 admin panel (`DEAL-US/silence-v3-admin-panel-uikit`) isn't pulled by default,
    /// as it requires the old Silence's admin API (`/_silence/v1`).
    pub fn defaults() -> CheapVec<Self> {
        CheapVec::from_vec(vec![Self {
            name: "web".into(),
            repo: "DEAL-US/silence-template-v3-ez-ui".into(),
            version: Self::latest(),
            paths: CheapVec::from_vec(vec!["web".into()]),
        }])
    }

    /// Whether the given templates are the default ones (see `Template::defaults`).
    pub fn are_defaults(templates: &CheapVec<Self>) -> bool {
        *templates == Self::defaults()
    }

    /// Commonly used templates, offered by `silence pull`'s picker.
    pub fn common() -> CheapVec<Self> {
        let mut templates = Self::defaults();

        templates.push(Self {
            name: "blank".into(),
            repo: "DEAL-US/silence-template-v3-blank".into(),
            version: Self::latest(),
            paths: CheapVec::from_vec(vec!["web".into()]),
        });

        templates
    }

    /// A template from a GitHub repository's URL (`https://github.com/{owner}/{repo}`, `github.com/{owner}/{repo}`
    /// or `{owner}/{repo}`), named after the repository.
    pub fn from_url(
        url: &str,
        paths: CheapVec<CompactString>,
        version: Option<CompactString>,
    ) -> Result<Self> {
        let repo = url
            .trim()
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_start_matches("github.com/")
            .trim_end_matches('/')
            .trim_end_matches(".git");

        let Some((owner, name)) = repo.split_once('/') else {
            bail!(
                "`{}` is not a GitHub repository (`{{owner}}/{{repo}}`).",
                url
            );
        };

        if [owner, name].iter().any(|part| {
            part.is_empty()
                || !part
                    .chars()
                    .all(|char| char.is_ascii_alphanumeric() || "-_.".contains(char))
        }) {
            bail!(
                "`{}` is not a GitHub repository (`{{owner}}/{{repo}}`).",
                url
            );
        }

        if paths.is_empty() {
            bail!("The paths of `{}` to pull were not specified.", repo);
        }

        Ok(Self {
            name: name.into(),
            repo: repo.into(),
            version: version.unwrap_or_else(Self::latest),
            paths,
        })
    }
}

/// A pulled template's version, stored in `TEMPLATES_LOCK`.
#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
struct LockedTemplate {
    repo: CompactString,
    version: CompactString,
}

/// A template pulled into the project and the files that changed.
#[derive(Clone, Serialize, Getters, Debug)]
#[getset(get = "pub")]
pub struct PulledTemplate {
    name: CompactString,
    version: CompactString,
    files: CheapVec<PulledFile>,
}

#[derive(Clone, Serialize, Getters, Debug)]
#[getset(get = "pub")]
pub struct PulledFile {
    path: PathBuf,
    status: PulledFileStatus,
}

#[derive(Clone, Copy, PartialEq, Serialize, Display, Debug)]
#[serde(rename_all = "snake_case")]
pub enum PulledFileStatus {
    #[display("added")]
    Added,
    #[display("updated")]
    Updated,
    #[display("removed")]
    Removed,
    /// The user's and the template's changes were merged.
    #[display("merged")]
    Merged,
    /// The user's and the template's changes overlap: conflict markers were written into the file
    /// (or the user's file was kept, if it isn't text or one of them removed it).
    #[display("conflict")]
    Conflict,
}

/// Pulls the given templates (all of them if none is given) into the project.
pub async fn pull(
    workspace_root: &Path,
    templates: &[Template],
    names: &[CompactString],
) -> Result<CheapVec<PulledTemplate>> {
    if let Some(name) = names
        .iter()
        .find(|name| !templates.iter().any(|template| template.name() == *name))
    {
        bail!("There is no template named `{}` in `templates`.", name);
    }

    let lock_path = workspace_root.join(TEMPLATES_LOCK);

    let mut lock = match read(&lock_path).await {
        Ok(content) => serde_json::from_slice::<BTreeMap<CompactString, LockedTemplate>>(&content)
            .wrap_err("Cannot parse the templates' lock file.")?,
        Err(_) => Default::default(),
    };

    let mut pulled_templates = CheapVec::new();

    for template in templates
        .iter()
        .filter(|template| names.is_empty() || names.contains(template.name()))
    {
        let version = resolve_version(template).await?;

        let remote = download(template, &version).await?;

        let base_dir = workspace_root
            .join(TEMPLATES_BASE_DIR)
            .join(template.name());

        // The merge base is only valid if it was pulled from the same repository.
        let base = match lock.get(template.name()) {
            Some(locked_template) if locked_template.repo == *template.repo() => {
                read_files(&base_dir).await?
            }
            _ => Files::new(),
        };

        let files = merge(workspace_root, &base, &remote).await?;

        // The pulled version becomes the next merge base.
        if try_exists(&base_dir).await? {
            remove_dir_all(&base_dir).await?;
        }

        for (path, content) in &remote {
            write_file(&base_dir.join(path), content).await?;
        }

        lock.insert(
            template.name().to_owned(),
            LockedTemplate {
                repo: template.repo().to_owned(),
                version: version.to_owned(),
            },
        );

        write(&lock_path, serde_json::to_string_pretty(&lock)?).await?;

        pulled_templates.push(PulledTemplate {
            name: template.name().to_owned(),
            version,
            files,
        });
    }

    Ok(pulled_templates)
}

/// Merges the remote files into the project's ones (see the module's docs).
async fn merge(
    workspace_root: &Path,
    base: &Files,
    remote: &Files,
) -> Result<CheapVec<PulledFile>> {
    let mut files = CheapVec::new();

    for path in base
        .keys()
        .chain(remote.keys().filter(|path| !base.contains_key(*path)))
    {
        let project_path = workspace_root.join(path);

        let local = read(&project_path).await.ok();

        let (base, local, remote) = (base.get(path), local.as_ref(), remote.get(path));

        let status = if local == remote {
            continue;
        } else if local == base {
            // Only the template changed it.
            match remote {
                Some(remote) => {
                    write_file(&project_path, remote).await?;

                    match local {
                        Some(_) => PulledFileStatus::Updated,
                        None => PulledFileStatus::Added,
                    }
                }
                None => {
                    remove_file(&project_path).await?;

                    // Remove the folders left empty (`remove_dir` fails if they aren't).
                    for dir in project_path.ancestors().skip(1) {
                        if dir == workspace_root || remove_dir(dir).await.is_err() {
                            break;
                        }
                    }

                    PulledFileStatus::Removed
                }
            }
        } else if remote == base {
            continue; // Only the user changed it.
        } else {
            // Both changed it.
            match (local, remote) {
                (Some(local), Some(remote)) => match (
                    str::from_utf8(base.map(|base| base.as_slice()).unwrap_or_default()),
                    str::from_utf8(local),
                    str::from_utf8(remote),
                ) {
                    (Ok(base), Ok(local), Ok(remote)) => match diffy::merge(base, local, remote) {
                        Ok(merged) => {
                            write_file(&project_path, merged.as_bytes()).await?;

                            PulledFileStatus::Merged
                        }
                        Err(conflicted) => {
                            write_file(&project_path, conflicted.as_bytes()).await?;

                            PulledFileStatus::Conflict
                        }
                    },
                    _ => PulledFileStatus::Conflict,
                },
                _ => PulledFileStatus::Conflict,
            }
        };

        files.push(PulledFile {
            path: path.to_owned(),
            status,
        });
    }

    Ok(files)
}

/// Resolves `latest` to the repository's latest tag (or `HEAD`, its default branch, if it has no tags).
async fn resolve_version(template: &Template) -> Result<CompactString> {
    if template.version() != LATEST {
        return Ok(template.version().to_owned());
    }

    let tags = serde_json::from_slice::<CheapVec<serde_json::Value>>(
        &get(&format!(
            "https://api.github.com/repos/{}/tags?per_page=100",
            template.repo()
        ))
        .await?,
    )
    .wrap_err_with(|| format!("Cannot read the tags of `{}`.", template.repo()))?;

    // Tags are sorted by their numbers (e.g. `v1.10.0` > `v1.9.0`).
    let version_key = |tag: &str| -> CheapVec<u64> {
        tag.split(|char: char| !char.is_ascii_digit())
            .filter_map(|number| number.parse().ok())
            .collect()
    };

    Ok(tags
        .iter()
        .filter_map(|tag| tag["name"].as_str())
        .max_by_key(|tag| version_key(tag))
        .unwrap_or("HEAD")
        .to_compact_string())
}

/// Downloads the template's archive at the given version and extracts its `paths`.
async fn download(template: &Template, version: &str) -> Result<Files> {
    let archive = get(&format!(
        "https://api.github.com/repos/{}/tarball/{}",
        template.repo(),
        version
    ))
    .await?;

    let (template, version) = (template.to_owned(), version.to_owned());

    // Decompressing is CPU-bound.
    spawn_blocking(move || -> Result<Files> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_ref()));

        let mut files = Files::new();

        for entry in archive
            .entries()
            .wrap_err_with(|| format!("Cannot read the archive of `{}`.", template.repo()))?
        {
            let mut entry = entry?;

            if !entry.header().entry_type().is_file() {
                continue;
            }

            // Entries are inside a `{owner}-{repo}-{commit}/` folder. Paths that could escape
            // the project's folder (e.g. `..`) are ignored.
            let path = entry.path()?.components().skip(1).collect::<PathBuf>();

            if path
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
                || path.starts_with(".silence")
                || !template
                    .paths()
                    .iter()
                    .any(|allowed| path.starts_with(allowed))
            {
                continue;
            }

            let mut content = Vec::new();

            entry.read_to_end(&mut content)?;

            files.insert(path, content);
        }

        if files.is_empty() {
            bail!(
                "The template `{}` ({}) has none of its paths ({}).",
                template.repo(),
                version,
                template.paths().join(", ")
            );
        }

        Ok(files)
    })
    .await?
}

/// Sends a GET request (following redirects) and returns the response's body.
/// NOTE: requests to GitHub's API are authenticated with `GITHUB_TOKEN` if set (e.g. for private repositories).
async fn get(url: &str) -> Result<ConnBytes> {
    let mut uri = url.parse::<hyper::Uri>()?;

    for _ in 0..MAX_REDIRECTS {
        let (Some("https"), Some(host)) = (uri.scheme_str(), uri.host().map(str::to_owned)) else {
            bail!("Only HTTPS URLs can be requested, got `{}`.", uri);
        };

        let tcp_stream = TcpStream::connect((host.as_str(), uri.port_u16().unwrap_or(443)))
            .await
            .wrap_err_with(|| format!("Cannot connect to `{}`.", host))?;

        let tls_stream = TLS_CONNECTOR
            .connect(ServerName::try_from(host.to_owned())?, tcp_stream)
            .await
            .wrap_err_with(|| format!("Cannot establish a TLS connection with `{}`.", host))?;

        let (mut sender, conn) = http1::handshake(TokioIo::new(tls_stream)).await?;

        tokio::spawn(conn);

        let mut request = Request::get(
            uri.path_and_query()
                .map(|path_and_query| path_and_query.as_str())
                .unwrap_or("/"),
        )
        .header(header::HOST, host.as_str())
        .header(header::USER_AGENT, "silence")
        .header(header::ACCEPT, "application/vnd.github+json");

        // The token is only sent to GitHub's API (and not to the redirections).
        if let Ok(token) = std::env::var("GITHUB_TOKEN")
            && host == "api.github.com"
        {
            request = request.header(header::AUTHORIZATION, format!("Bearer {}", token));
        }

        let response = sender
            .send_request(request.body(Empty::<ConnBytes>::new())?)
            .await
            .wrap_err_with(|| format!("Cannot get `{}`.", uri))?;

        match response.status() {
            status if status.is_redirection() => {
                uri = response
                    .headers()
                    .get(header::LOCATION)
                    .ok_or(eyre!("`{}` redirects nowhere.", uri))?
                    .to_str()?
                    .parse()?;
            }
            StatusCode::OK => {
                return Ok(Limited::new(response.into_body(), MAX_RESPONSE_SIZE)
                    .collect()
                    .await
                    .map_err(|err| eyre!("Cannot get `{}`. {}", uri, err))?
                    .to_bytes());
            }
            StatusCode::NOT_FOUND => bail!(
                "Cannot find `{}`. HINT: set `GITHUB_TOKEN` for private repositories.",
                uri
            ),
            status => bail!("Cannot get `{}` ({}).", uri, status),
        }
    }

    bail!("Too many redirects requesting `{}`.", url)
}

/// Reads all files inside the given folder (none if it doesn't exist).
async fn read_files(dir: &Path) -> Result<Files> {
    let mut files = Files::new();

    let mut pending = vec![dir.to_owned()];

    while let Some(current_dir) = pending.pop() {
        let Ok(mut entries) = read_dir(&current_dir).await else {
            continue;
        };

        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();

            match entry.file_type().await?.is_dir() {
                true => pending.push(path),
                false => {
                    let content = read(&path).await?;

                    files.insert(path.strip_prefix(dir)?.to_owned(), content);
                }
            }
        }
    }

    Ok(files)
}

/// Writes a file, creating its parent folders.
async fn write_file(path: &Path, content: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        create_dir_all(parent).await?;
    }

    write(path, content)
        .await
        .wrap_err_with(|| format!("Cannot write `{}`.", path.display()))
}
