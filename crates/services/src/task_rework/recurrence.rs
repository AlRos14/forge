//! Similarity can inform a repair. Only durable, identical inputs can stop an action.
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

pub(crate) const UNCHANGED: &str = "Forge stopped a repeated action on unchanged review inputs.";

type HistoryRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
    bool,
);
pub(super) struct History(Vec<HistoryRow>);

fn terms(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| s.chars().count() >= 4)
        .take(96)
        .map(str::to_lowercase)
        .collect()
}

fn related(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    let common = a.intersection(b).count();
    common >= 5 && common * 2 >= a.len().min(b.len())
}

impl History {
    pub(super) async fn load(db: &db::SqliteDb, report: &str, version: i64) -> crate::Result<Self> {
        Ok(Self(
            sqlx::query_as::<_, HistoryRow>(include_str!("recurrence.sql"))
                .bind(report)
                .bind(version)
                .fetch_all(db.pool())
                .await?,
        ))
    }

    pub(super) fn signal(
        &self,
        id: &str,
        invariant: Option<&str>,
        locations: &[Value],
    ) -> Option<Value> {
        let paths: HashSet<_> = locations
            .iter()
            .filter_map(|l| l["path"].as_str())
            .collect();
        let words = terms(invariant.unwrap_or_default());
        let mut corrections = BTreeSet::new();
        let mut unchanged = BTreeSet::new();
        let mut exact = false;
        let mut rechecked = false;
        let mut previous_report = None;
        for (prior, report, unit, path, rule, same, recheck) in &self.0 {
            if *recheck {
                rechecked |= *same && prior == id;
                continue;
            }
            let Some(unit) = unit else { continue };
            if prior == id {
                exact = true;
                if *same {
                    unchanged.insert(unit);
                }
            } else {
                let (Some(path), Some(rule)) = (path, rule) else {
                    continue;
                };
                if !paths.contains(path.as_str())
                    || words.is_empty()
                    || !(Some(rule.as_str()) == invariant || related(&words, &terms(rule)))
                {
                    continue;
                }
            }
            corrections.insert(unit);
            previous_report.get_or_insert(report);
        }
        if !exact && !rechecked && corrections.len() < 2 {
            return None;
        }
        Some(json!({
            "integrated_corrections": corrections.len(),
            "previous_report":previous_report,
            "exact_finding":exact,
            "rechecked_unchanged":rechecked,
            "unchanged_corrections":unchanged.len(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn p0_recurrence_counts_distinct_integrations_and_never_promotes_similarity() {
        let rule = "Observability and privacy exclude secrets from logs and artifacts";
        let paths = [json!({"path":"tests/a.py"})];
        let row = |id: &str| {
            (
                "old".into(),
                "r1".into(),
                Some(id.into()),
                Some("tests/a.py".into()),
                Some(rule.into()),
                true,
                false,
            )
        };
        let mut h = History(vec![row("u1"), row("u1")]);
        assert!(h.signal("new", Some(rule), &paths).is_none());
        h.0.push(row("u2"));
        assert!(h.signal("new", Some(rule), &[]).is_none());
        assert!(h
            .signal("new", Some("Different contract"), &paths)
            .is_none());
        let similar = h
            .signal(
                "new",
                Some("Privacy and observability keep secrets out of logs and artifacts"),
                &paths,
            )
            .unwrap();
        assert_eq!(similar["integrated_corrections"], 2);
        assert_eq!(similar["unchanged_corrections"], 0);
        assert_eq!(similar["exact_finding"], false);
        assert_eq!(
            h.signal("old", None, &[]).unwrap()["unchanged_corrections"],
            2
        );
        h.0.push(("new".into(), "r3".into(), None, None, None, false, true));
        assert!(h.signal("new", None, &[]).is_none());
        h.0.push(("new".into(), "r4".into(), None, None, None, true, true));
        assert_eq!(
            h.signal("new", None, &[]).unwrap()["rechecked_unchanged"],
            true
        );
    }
}
