use std::env;

pub fn namespace(service: &str) -> String {
    let prefix = env::var("CCA_V2_SECRET_NAMESPACE_PREFIX")
        .ok()
        .map(|value| value.trim().trim_end_matches('.').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "dev.cca.desktop".into());
    format!("{prefix}.{service}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_namespace_is_stable() {
        std::env::remove_var("CCA_V2_SECRET_NAMESPACE_PREFIX");
        assert_eq!(namespace("claude"), "dev.cca.desktop.claude");
    }
}
