//! What to ask the phone for: the conversations as partitions, and the cmd 590 request bodies.

use std::collections::{HashMap, HashSet};

use olaz_wire::{clean_group_id, group_conv_id, strip_user_prefix};
use serde_json::{Value, json};

/// Partitions one request may name (official `buildPrepareQuery`, `getQueryCount() < 30`).
pub const PARTITIONS_PER_REQUEST: usize = 30;
/// Messages the phone puts in one batch.
const BATCH_SIZE: u32 = 2000;
const NO_LIMIT: i64 = i32::MAX as i64;
/// JavaScript's `Number.MAX_SAFE_INTEGER`: no upper time bound.
const MAX_TIMESTAMP: i64 = 9_007_199_254_740_991;

/// One conversation to ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    /// `oneone/<global id>` or `group/<global id>`.
    pub name: String,
    pub conv_id: String,
    pub is_group: bool,
    pub global_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub partitions: Vec<Partition>,
    /// Conversations left out because Zalo gave them no global id.
    pub skipped: usize,
}

pub fn partition_name(global_id: &str, is_group: bool) -> String {
    format!("{}/{global_id}", if is_group { "group" } else { "oneone" })
}

/// Partitions for `conversations` (id, is group), each once and never "Cloud của tôi" (`self_conv_id`).
///
/// `users`: uid → global id. `groups`: bare group id → global id. `phone_ts`: the phone's own list, global id →
/// newest message time. When the phone sent one, only its conversations are asked for, newest first.
pub fn build_plan(
    conversations: &[(String, bool)],
    users: &HashMap<String, String>,
    groups: &HashMap<String, String>,
    self_conv_id: Option<&str>,
    phone_ts: &HashMap<String, u64>,
) -> Plan {
    let mut plan = Plan::default();
    let mut seen = HashSet::new();
    for (id, is_group) in conversations {
        if id.is_empty() || Some(id.as_str()) == self_conv_id || !seen.insert((id, is_group)) {
            continue;
        }
        let (conv_id, global_id) = if *is_group {
            let bare = clean_group_id(id);
            (group_conv_id(&bare), groups.get(&bare))
        } else {
            let uid = strip_user_prefix(id);
            let global_id = users.get(&uid);
            (uid, global_id)
        };
        let Some(global_id) = global_id.filter(|g| !g.is_empty()) else {
            plan.skipped += 1;
            continue;
        };
        if phone_ts.is_empty() || phone_ts.contains_key(global_id) {
            plan.partitions.push(Partition {
                name: partition_name(global_id, *is_group),
                conv_id,
                is_group: *is_group,
                global_id: global_id.clone(),
            });
        }
    }
    // Stable: conversations with the same time keep the order given.
    plan.partitions
        .sort_by_key(|p| std::cmp::Reverse(phone_ts.get(&p.global_id).copied().unwrap_or(0)));
    plan
}

/// The fields of a cmd 590 body that change from one request to the next.
pub(crate) struct Request<'a> {
    pub sync_id: &'a str,
    pub ik_public: &'a str,
    pub ek_public: &'a str,
    pub temp_key: &'a str,
    pub device_name: &'a str,
    /// Position in the transfer; only request 0 carries the one-time `tempKey`.
    pub ussidx: usize,
    /// `None` asks for the conversation list.
    pub partitions: Option<&'a [Partition]>,
}

impl Request<'_> {
    pub(crate) fn body(&self) -> Value {
        let query = |partition: &str| json!({"partition": partition, "from": 0, "to": MAX_TIMESTAMP, "limit": NO_LIMIT});
        let (kind, queries): (_, Vec<Value>) = match self.partitions {
            None => ("conversation", vec![query("")]),
            Some(list) => ("message", list.iter().map(|p| query(&p.name)).collect()),
        };
        json!({
            "syncId": self.sync_id,
            "syncType": 0,
            "ek": self.ek_public,
            "ik": self.ik_public,
            "toDevice": 0,
            "tempKey": self.temp_key,
            "deviceName": self.device_name,
            "req": {"type": kind, "priority": 1, "queries": queries, "batchSize": BATCH_SIZE},
            "ver": 1,
            "ussidx": self.ussidx,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ports of `extractMobileSyncEventsAndPlan` and `fastPhoneSyncPlanFiltersAndSortsNewestFirst…`.
    #[test]
    fn plans_what_the_phone_has_newest_first() {
        let map = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(a, b)| ((*a).into(), (*b).into()))
                .collect()
        };
        let threads = |list: &[&str]| -> Vec<(String, bool)> {
            list.iter()
                .map(|id| ((*id).into(), id.starts_with('g')))
                .collect()
        };
        let names = |plan: &Plan| -> Vec<String> {
            plan.partitions.iter().map(|p| p.name.clone()).collect()
        };
        let known = threads(&["111", "g222", "333", "cloud_me", "111"]);
        let (users, groups) = (map(&[("111", "G111")]), map(&[("222", "G222")]));
        let plan = build_plan(&known, &users, &groups, Some("cloud_me"), &HashMap::new());
        assert_eq!(names(&plan), ["oneone/G111", "group/G222"]);
        assert_eq!(
            (plan.partitions[1].conv_id.as_str(), plan.skipped),
            ("g222", 1)
        );

        let known = threads(&["1", "2", "g3", "4"]);
        let users = map(&[("1", "EMPTY"), ("2", "OLD"), ("4", "MID")]);
        let phone = [("OLD", 1), ("MID", 50), ("GRP", 99)].map(|(id, ts)| (id.into(), ts));
        let plan = build_plan(&known, &users, &map(&[("3", "GRP")]), None, &phone.into());
        assert_eq!(names(&plan), ["group/GRP", "oneone/MID", "oneone/OLD"]);
        assert_eq!(plan.skipped, 0);
    }
}
