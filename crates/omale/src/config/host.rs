//! The `[host]` section: settings the host reads for itself, never handed to
//! a module.

#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct HostSettings {
    pub(crate) apply_declared: ApplyDeclared,
    /// Raised by the deployment with each config change: an old pod
    /// restarting mid-rollout cannot apply stale declared resources over newer
    /// ones.
    pub(crate) declared_generation: Option<u64>,
    /// A crashed relay leader is replaced within about this long; shorter
    /// means faster failover and more lease writes.
    pub(crate) relay_lease_seconds: Option<u64>,
    pub(crate) host_pool_size: Option<u32>,
    /// Per module and instance.
    pub(crate) module_pool_size: Option<u32>,
}

impl HostSettings {
    /// Under three seconds the renewal (a third of the lease) would race the
    /// database round trip; a pool of zero could never serve.
    pub(super) fn check(&self) -> anyhow::Result<()> {
        in_range("relay_lease_seconds", self.relay_lease_seconds, 3, 3600)?;
        in_range(
            "host_pool_size",
            self.host_pool_size.map(u64::from),
            1,
            1000,
        )?;
        in_range(
            "module_pool_size",
            self.module_pool_size.map(u64::from),
            1,
            1000,
        )
    }
}

fn in_range(key: &str, value: Option<u64>, min: u64, max: u64) -> anyhow::Result<()> {
    match value {
        Some(v) if !(min..=max).contains(&v) => {
            anyhow::bail!("[host] {key} = {v} is out of range: allowed {min} to {max}")
        }
        _ => Ok(()),
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ApplyDeclared {
    #[default]
    Off,
    Boot,
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::super::{resolve, section_into, Accumulator, Resolved, Sources, HOST_SECTION};
    use super::HostSettings;

    fn resolve_inline(inline: &str) -> anyhow::Result<Resolved> {
        let src = Sources {
            code: &[],
            file: None,
            dirs: &[],
            inline: Some(inline),
        };
        resolve(src, &["todos"])
    }

    #[test]
    fn host_tuning_keys_parse_from_files_and_env() {
        let r = resolve_inline("[host]\nrelay_lease_seconds = 12\nhost_pool_size = 4\n").unwrap();
        assert_eq!(r.host.relay_lease_seconds, Some(12));
        assert_eq!(r.host.host_pool_size, Some(4));
        assert_eq!(r.host.module_pool_size, None);

        let modules = ["todos", HOST_SECTION];
        let mut acc = Accumulator {
            modules: &modules,
            sections: HashMap::new(),
            declared: Vec::new(),
        };
        acc.apply_env_var(
            "OMALE_CFG_HOST__MODULE_POOL_SIZE",
            "HOST__MODULE_POOL_SIZE",
            "7".into(),
        )
        .unwrap();
        let host: HostSettings = section_into(HOST_SECTION, acc.sections.remove("host")).unwrap();
        assert_eq!(host.module_pool_size, Some(7));
    }

    #[test]
    fn host_tuning_out_of_range_fails_naming_key_and_range() {
        for (toml, key, range) in [
            (
                "relay_lease_seconds = 2",
                "relay_lease_seconds",
                "3 to 3600",
            ),
            (
                "relay_lease_seconds = 4000",
                "relay_lease_seconds",
                "3 to 3600",
            ),
            ("host_pool_size = 0", "host_pool_size", "1 to 1000"),
            ("module_pool_size = 0", "module_pool_size", "1 to 1000"),
        ] {
            let err = resolve_inline(&format!("[host]\n{toml}\n"))
                .err()
                .expect("out of range")
                .to_string();
            assert!(
                err.contains(&format!("[host] {key}")) && err.contains(range),
                "{err}"
            );
        }
    }
}
