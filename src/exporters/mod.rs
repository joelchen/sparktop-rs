//! Embedded exporter stack (`node_exporter` + `dcgm-exporter`) for NVIDIA DGX Spark nodes.

/// Embedded `docker-compose.yml` bytes for deploying the exporter stack onto a Spark node.
pub const COMPOSE_YAML: &[u8] = include_bytes!("docker-compose.yml");

/// Embedded `docker-compose.yml` UTF-8 string.
pub const COMPOSE_YAML_STR: &str = include_str!("docker-compose.yml");

/// Returns the embedded `docker-compose.yml` content for DGX Spark exporter deployment.
pub const fn compose_yaml() -> &'static str {
    COMPOSE_YAML_STR
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn test_embedded_compose_contains_exporters() {
        let yaml = compose_yaml();
        assert!(yaml.contains("prom/node-exporter:v1.8.2"));
        assert!(yaml.contains("nvcr.io/nvidia/k8s/dcgm-exporter:3.3.9-3.6.1-ubuntu22.04"));
        assert!(yaml.contains("sparktop-node-exporter"));
        assert!(yaml.contains("sparktop-dcgm-exporter"));
        assert_eq!(COMPOSE_YAML, yaml.as_bytes());
    }
}
