use super::{INVALID, Result, Store, UNAVAILABLE, directory_policy, sql};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Serialize, Deserialize)]
pub(super) struct Inputs {
    pub source: Value,
    policy: String,
    deny: BTreeSet<String>,
}

impl Inputs {
    fn effective(&self) -> Result<directory_policy::Directory> {
        let mut current = directory_policy::validate(&self.source.to_string(), &self.policy)?;
        for member in &self.deny {
            if let Some(record) = current.members.get_mut(member) {
                record.active = false;
            }
        }
        Ok(current)
    }
}

impl Store {
    fn saved_inputs(&self) -> Result<Option<(i64, Inputs)>> {
        let saved: Option<(i64, String)> = sql(self
            .db
            .query_row("SELECT revision, inputs FROM directory", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional())?;
        saved
            .map(|(revision, data)| {
                serde_json::from_str(&data)
                    .map(|input| (revision, input))
                    .map_err(|_| UNAVAILABLE)
            })
            .transpose()
    }

    pub(super) fn inputs(&self) -> Result<Inputs> {
        self.saved_inputs()?
            .map(|(_, input)| input)
            .ok_or(UNAVAILABLE)
    }

    pub(super) fn publish(&mut self, members: Option<String>, policy: String) -> Result<Value> {
        let previous = self.saved_inputs()?;
        if self.scim_enabled && previous.is_some() && members.is_some() {
            return Err("source_owned_by_scim");
        }
        let source = if let Some(members) = members {
            directory_policy::validate(&members, &policy)?;
            serde_json::from_str(&members).map_err(|_| INVALID)?
        } else {
            previous.as_ref().ok_or(INVALID)?.1.source.clone()
        };
        let after = Inputs {
            source,
            policy,
            deny: previous
                .as_ref()
                .map(|(_, i)| i.deny.clone())
                .unwrap_or_default(),
        };
        let before = previous
            .as_ref()
            .map(|(_, i)| json!(i))
            .unwrap_or(Value::Null);
        let audit =
            json!({"actor":self.admin_actor,"action":"publish","before":before,"after":after});
        self.commit(after, audit)
    }

    pub(super) fn set_deny(&mut self, member: &str, deny: bool) -> Result<Value> {
        let mut next = self.inputs()?;
        let record = next.source["users"]
            .as_array()
            .and_then(|users| users.iter().find(|row| row["userName"] == member))
            .ok_or("unknown_member")?;
        let active = record["active"].as_bool().ok_or(UNAVAILABLE)?;
        let was_denied = next.deny.contains(member);
        if deny {
            next.deny.insert(member.into());
        } else {
            next.deny.remove(member);
        }
        if was_denied == deny {
            return Ok(json!({"revision":self.directory()?.0}));
        }
        let fact = |denied: bool| json!({"source_active":active,"admin_denied":denied,"effective_active":active && !denied});
        let audit = json!({"actor":self.admin_actor,"action":if deny {"disable"} else {"enable"},"member":member,"before":fact(was_denied),"after":fact(deny)});
        self.commit(next, audit)
    }

    pub(super) fn commit(&mut self, inputs: Inputs, mut audit: Value) -> Result<Value> {
        let effective = inputs.effective()?;
        let revision = match self.saved_inputs()? {
            Some((revision, _)) => {
                if self.directory()?.1.team != effective.team {
                    return Err(INVALID);
                }
                revision.checked_add(1).ok_or(UNAVAILABLE)?
            }
            None => 1,
        };
        let snapshot = serde_json::to_string(&effective).map_err(|_| INVALID)?;
        let data = serde_json::to_string(&inputs).map_err(|_| INVALID)?;
        audit["revision"] = json!(revision);
        let row = serde_json::to_string(&audit).map_err(|_| INVALID)?;
        if row.len() > super::WIRE_LIMIT / 2 {
            return Err(INVALID);
        }
        let tx = sql(self.db.transaction())?;
        sql(tx.execute("INSERT INTO directory VALUES(1,?1,?2,?3) ON CONFLICT(singleton) DO UPDATE SET revision=excluded.revision,snapshot=excluded.snapshot,inputs=excluded.inputs",params![revision,snapshot,data]))?;
        sql(tx.execute(
            "INSERT INTO entitlement VALUES(?1,?2)",
            params![revision, row],
        ))?;
        sql(tx.commit())?;
        Ok(json!({"revision":revision}))
    }

    pub(super) fn entitlements(&self, after: i64) -> Result<Value> {
        if after < 0 {
            return Err(INVALID);
        }
        let row: Option<(i64,String)>=sql(self.db.query_row("SELECT revision,record FROM entitlement WHERE revision>?1 ORDER BY revision LIMIT 1",[after],|r|Ok((r.get(0)?,r.get(1)?))).optional())?;
        match row {
            Some((revision, row)) => {
                let row: Value = serde_json::from_str(&row).map_err(|_| UNAVAILABLE)?;
                Ok(json!({"entries":[row],"last":revision}))
            }
            None => Ok(json!({"entries":[],"last":null})),
        }
    }
}
