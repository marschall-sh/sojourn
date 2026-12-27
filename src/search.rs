use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

use crate::inventory::Host;

pub struct SearchEngine {
    matcher: SkimMatcherV2,
}

impl SearchEngine {
    pub fn new() -> Self {
        Self {
            matcher: SkimMatcherV2::default(),
        }
    }

    /// Every space-separated term must match. `field:value` narrows by source,
    /// group, user or location; a leading `!` excludes. Other terms are fuzzy.
    pub fn search(
        &self,
        query: &str,
        hosts: &[Host],
        location: impl Fn(&Host) -> Option<String>,
    ) -> Vec<(usize, i64)> {
        let mut results: Vec<(usize, i64)> = hosts
            .iter()
            .enumerate()
            .filter_map(|(i, host)| {
                let text = host.search_string();
                let mut score = 0;
                for term in query.split_whitespace() {
                    let (negated, term) = match term.strip_prefix('!') {
                        Some(rest) => (true, rest),
                        None => (false, term),
                    };
                    if term.is_empty() {
                        continue;
                    }
                    let found = match field_match(term, host, &location) {
                        Some(matched) => matched.then_some(0),
                        // Exclusions are literal: fuzzy would remove far too much.
                        None if negated => text.to_lowercase().contains(&term.to_lowercase()).then_some(0),
                        None => self.matcher.fuzzy_match(&text, term),
                    };
                    match found {
                        Some(points) if !negated => score += points,
                        None if negated => {}
                        _ => return None,
                    }
                }
                Some((i, score))
            })
            .collect();

        results.sort_by(|a, b| b.1.cmp(&a.1));
        results
    }

    pub fn highlight_indices(&self, text: &str, query: &str) -> Vec<usize> {
        let mut found: Vec<usize> = query
            .split_whitespace()
            .filter(|term| !term.starts_with('!'))
            .filter_map(|term| self.matcher.fuzzy_indices(text, term))
            .flat_map(|(_, indices)| indices)
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }
}

/// `None` when the term is not a field filter.
fn field_match(term: &str, host: &Host, location: &impl Fn(&Host) -> Option<String>) -> Option<bool> {
    let (field, value) = term.split_once(':')?;
    let value = value.to_lowercase();
    let has = |text: &str| text.to_lowercase().contains(&value);
    let teleport = host.source == "teleport";
    Some(match field {
        "source" | "group" | "user" | "location" if value.is_empty() => true,
        "source" if value == "ssh" => !teleport,
        "source" => has(&host.source),
        "group" => host.groups.iter().any(|g| has(g)),
        "user" => host.user.as_deref().is_some_and(has),
        "location" => location(host).is_some_and(|l| has(&l)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(query: &str) -> Vec<String> {
        let host = |name: &str, source: &str, group: &str, ip: &str, user: &str| Host {
            hostname: name.into(),
            source: source.into(),
            groups: vec![group.into()],
            ip: Some(ip.into()),
            user: Some(user.into()),
            ..Host::default()
        };
        let hosts = [
            host("web-prod", "hosts.yml", "frontend", "10.1.0.1", "ubuntu"),
            host("db-prod", "teleport", "database", "10.2.0.1", "postgres"),
            host("db-staging", "hosts.yml", "database", "10.1.0.2", "postgres"),
        ];
        let location = |h: &Host| h.ip.as_deref().filter(|ip| ip.starts_with("10.1.")).map(|_| "Home Lab".to_string());
        let mut found: Vec<String> = SearchEngine::new()
            .search(query, &hosts, location)
            .into_iter()
            .map(|(i, _)| hosts[i].hostname.clone())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn filters_by_field_word_order_and_negation() {
        assert_eq!(names("source:teleport"), ["db-prod"]);
        assert_eq!(names("source:ssh"), ["db-staging", "web-prod"]);
        assert_eq!(names("group:data !staging"), ["db-prod"]);
        assert_eq!(names("location:home user:postgres"), ["db-staging"]);
        assert_eq!(names("prod db"), ["db-prod"]);
        assert!(names("group:nothing").is_empty());
        assert_eq!(names("!source:teleport !web"), ["db-staging"]);
        // A half-typed filter must not empty the list.
        assert_eq!(names("group:").len(), 3);
        assert_eq!(names("!").len(), 3);
    }

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn any_query_is_safe(query in "\\PC{0,24}", name in "\\PC{0,16}") {
            let hosts = [Host { hostname: name.clone(), ..Host::default() }];
            let engine = SearchEngine::new();
            let _ = engine.search(&query, &hosts, |_| Some("Home".into()));
            let chars = name.chars().count();
            prop_assert!(engine.highlight_indices(&name, &query).iter().all(|&i| i < chars));
        }
    }
}
