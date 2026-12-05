//! Identity of this build. The window compares it with the service's to decide whether the
//! service must be updated, and both refuse config writes across different builds (an older
//! build would silently drop settings it does not know).

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Build {
    pub version: String,
    pub commit: String,
    /// Unix seconds at compile time; 0 for services from before builds were stamped.
    pub time: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Same,
    /// The service runs an older build than this window: update it.
    ServiceOlder,
    /// This window is the older one.
    ServiceNewer,
}

impl Build {
    pub fn current() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").into(),
            commit: env!("MEOW_BUILD_COMMIT").into(),
            time: env!("MEOW_BUILD_TIME").parse().unwrap_or(0),
        }
    }

    /// e.g. `0.1.0 · a1b2c3d · 12-05 22:40`.
    pub fn label(&self) -> String {
        let mut parts = vec![if self.version.is_empty() { "?".to_string() } else { self.version.clone() }];
        if !self.commit.is_empty() {
            parts.push(self.commit.clone());
        }
        parts.push(match chrono::DateTime::from_timestamp(self.time as i64, 0).filter(|_| self.time > 0) {
            Some(t) => t.with_timezone(&chrono::Local).format("%m-%d %H:%M").to_string(),
            None => "unstamped build".into(),
        });
        parts.join(" · ")
    }

    /// How a service running `self` relates to this window's build `ours`.
    pub fn relation_to(&self, ours: &Build) -> Relation {
        if self == ours {
            Relation::Same
        } else if self.time > ours.time {
            Relation::ServiceNewer
        } else {
            Relation::ServiceOlder
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_builds_by_stamp() {
        let ours = Build { version: "0.1.0".into(), commit: "abc1234".into(), time: 2_000 };
        assert_eq!(ours.relation_to(&ours), Relation::Same);
        assert_eq!(Build::default().relation_to(&ours), Relation::ServiceOlder, "unstamped = old");
        assert_eq!(Build { time: 3_000, ..ours.clone() }.relation_to(&ours), Relation::ServiceNewer);
        assert_eq!(Build { time: 1_000, ..ours.clone() }.relation_to(&ours), Relation::ServiceOlder);
        assert!(ours.label().starts_with("0.1.0 · abc1234 · "));
        assert_eq!(Build { version: "0.1.0".into(), ..Default::default() }.label(), "0.1.0 · unstamped build");
    }
}
