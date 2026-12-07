//! What the deployment says: addresses, database, auth chain, module selection
//! and config sources. The host reads the environment here; modules never do.

use std::collections::HashSet;
use std::net::SocketAddr;

use crate::host::{parse_module_selection, Gated, Host};
use crate::tenancy::AuthChain;

pub(super) struct Listen {
    pub(super) database_url: String,
    pub(super) addr: SocketAddr,
    /// `None` serves the operator surface nowhere.
    pub(super) operator_addr: Option<SocketAddr>,
}

pub(super) fn listen(host: &Host<Gated>) -> anyhow::Result<Listen> {
    let database_url = host
        .database_url
        .clone()
        .or_else(|| std::env::var("OMALE_DATABASE_URL").ok())
        .ok_or_else(|| {
            anyhow::anyhow!("no database url: set OMALE_DATABASE_URL or .database_url(...)")
        })?;
    let addr = host
        .addr
        .or_else(|| {
            std::env::var("OMALE_ADDR")
                .ok()
                .and_then(|s| s.parse().ok())
        })
        .unwrap_or_else(|| ([127, 0, 0, 1], 8080).into());
    // A set-but-unparsable operator address fails the boot rather than
    // silently dropping the operator listener.
    let operator_addr = match host.operator_addr {
        Some(a) => Some(a),
        None => match std::env::var("OMALE_OPERATOR_ADDR") {
            Ok(s) if !s.trim().is_empty() => Some(s.trim().parse().map_err(|e| {
                anyhow::anyhow!("OMALE_OPERATOR_ADDR '{s}' is not a socket address: {e}")
            })?),
            _ => None,
        },
    };
    Ok(Listen {
        database_url,
        addr,
        operator_addr,
    })
}

pub(super) fn auth_chain(host: &mut Host<Gated>) -> anyhow::Result<AuthChain> {
    crate::tenancy::resolve_chain(
        std::mem::take(&mut host.authenticators),
        std::mem::take(&mut host.operator_policy),
        |k| std::env::var(k).ok(),
        !cfg!(debug_assertions),
        !host.op_mode,
    )
}

pub(crate) struct Selection(Option<HashSet<String>>);

impl Selection {
    pub(crate) fn is_enabled(&self, name: &str) -> bool {
        self.0.as_ref().is_none_or(|s| s.contains(name))
    }

    /// Instances with the same selection share a durable cursor (work
    /// distributes within the slice); different selections must each receive
    /// a subject's full stream. The whole product is the literal `all`:
    /// adding a module later does not rename the durable.
    #[cfg_attr(not(feature = "nats"), allow(dead_code))]
    pub(super) fn slice_identity(&self) -> String {
        match &self.0 {
            None => "all".to_string(),
            Some(set) => {
                let mut names: Vec<&str> = set.iter().map(String::as_str).collect();
                names.sort_unstable();
                let safe: String = names
                    .join("-")
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() {
                            c.to_ascii_lowercase()
                        } else {
                            '_'
                        }
                    })
                    .collect();
                if safe.len() <= 48 {
                    format!("s_{safe}")
                } else {
                    use sha2::Digest;
                    let digest = sha2::Sha256::digest(safe.as_bytes());
                    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
                    format!("s_{hex}")
                }
            }
        }
    }
}

/// Selection can only remove capability: the gate posture is typestate and
/// entitlement providers are not modules.
pub(super) fn selection(
    host: &Host<Gated>,
    module_names: &[&'static str],
) -> anyhow::Result<Selection> {
    let enabled: Option<HashSet<String>> = match host.enabled.clone().or_else(|| {
        std::env::var("OMALE_MODULES")
            .ok()
            .map(|s| parse_module_selection(&s))
    }) {
        Some(list) => {
            anyhow::ensure!(
                !list.is_empty(),
                "empty module selection: list at least one of: {}",
                module_names.join(", ")
            );
            for name in &list {
                anyhow::ensure!(
                    module_names.contains(&name.as_str()),
                    "unknown module '{name}' in selection; registered: {}",
                    module_names.join(", ")
                );
            }
            Some(list.into_iter().collect())
        }
        None => None,
    };
    Ok(Selection(enabled))
}

pub(super) fn config(
    host: &Host<Gated>,
    module_names: &[&'static str],
) -> anyhow::Result<crate::config::Resolved> {
    let config_file = host.config_file.clone().or_else(|| {
        std::env::var_os("OMALE_CONFIG_FILE")
            .filter(|v| !v.is_empty())
            .map(Into::into)
    });
    let config_dirs = if host.config_dirs.is_empty() {
        std::env::var_os("OMALE_CONFIG_DIR")
            .map(|v| config_dirs_from(&v))
            .unwrap_or_default()
    } else {
        host.config_dirs.clone()
    };
    crate::config::resolve(
        crate::config::Sources {
            code: &host.config_values,
            file: config_file.as_deref(),
            dirs: &config_dirs,
            inline: host.config_toml.as_deref(),
        },
        module_names,
    )
}

/// A key set in `[host]` wins over the timing and sizing the test host builds
/// in; unset keys keep them.
pub(super) fn tune(host: &mut Host<Gated>, settings: &crate::config::HostSettings) {
    if let Some(secs) = settings.relay_lease_seconds {
        host.relay_lease =
            crate::events::LeaseTiming::from_ttl(std::time::Duration::from_secs(secs));
    }
    if let Some(n) = settings.host_pool_size {
        host.pool_sizing.host_max = n;
    }
    if let Some(n) = settings.module_pool_size {
        host.pool_sizing.module_max = n;
    }
}

fn config_dirs_from(raw: &std::ffi::OsStr) -> Vec<std::path::PathBuf> {
    std::env::split_paths(raw)
        .filter(|p| !p.as_os_str().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::config_dirs_from;
    use std::path::PathBuf;

    #[test]
    fn the_config_dir_variable_is_a_path_list() {
        let list = std::env::join_paths(["/etc/app/config.d", "/etc/app/dev.d"]).unwrap();
        assert_eq!(
            config_dirs_from(&list),
            vec![
                PathBuf::from("/etc/app/config.d"),
                PathBuf::from("/etc/app/dev.d")
            ]
        );
        assert_eq!(
            config_dirs_from("/one".as_ref()),
            vec![PathBuf::from("/one")]
        );
        assert!(config_dirs_from("".as_ref()).is_empty());
    }
}

#[cfg(test)]
mod tuning_tests {
    use std::time::Duration;

    use super::tune;
    use crate::config::HostSettings;

    #[test]
    fn host_settings_size_the_lease_and_the_pools() {
        let mut host = crate::Host::new().entitlement(crate::Open);
        tune(&mut host, &HostSettings::default());
        assert_eq!(host.relay_lease.ttl, Duration::from_secs(30));
        assert_eq!(
            (host.pool_sizing.host_max, host.pool_sizing.module_max),
            (10, 5)
        );

        let settings = HostSettings {
            relay_lease_seconds: Some(12),
            host_pool_size: Some(4),
            module_pool_size: Some(3),
            ..Default::default()
        };
        tune(&mut host, &settings);
        assert_eq!(
            (host.relay_lease.ttl, host.relay_lease.renew_every),
            (Duration::from_secs(12), Duration::from_secs(4))
        );
        assert_eq!(
            (host.pool_sizing.host_max, host.pool_sizing.module_max),
            (4, 3)
        );
    }
}
