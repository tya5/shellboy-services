use super::{INVALID, Result, Store, UNAVAILABLE, directory_policy, sql};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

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

    fn subjects(&self) -> Result<BTreeMap<Vec<String>, Value>> {
        let source = directory_policy::audit_source(&self.source)?;
        let policy = directory_policy::audit_policy(&self.policy)?;
        let mut subjects = BTreeMap::new();
        let mut add = |kind: &str, keys: &[&Value], value: Value| -> Result<()> {
            let mut key = vec![kind.into()];
            for item in keys {
                key.push(item.as_str().ok_or(INVALID)?.into());
            }
            subjects.insert(key, value);
            Ok(())
        };
        for user in source["users"].as_array().ok_or(INVALID)? {
            let member = &user["userName"];
            let active = user["active"].as_bool().ok_or(INVALID)?;
            let denied = self.deny.contains(member.as_str().ok_or(INVALID)?);
            add(
                "member",
                &[member],
                json!({"source":user,"source_active":active,"admin_denied":denied,"effective_active":active && !denied}),
            )?;
        }
        for group in source["groups"].as_array().ok_or(INVALID)? {
            add("group", &[&group["id"]], group.clone())?;
        }
        for tuple in policy["tuples"].as_array().ok_or(INVALID)? {
            add(
                "relation",
                &[&tuple["relation"], &tuple["from"], &tuple["to"]],
                tuple.clone(),
            )?;
        }
        add(
            "relation-settings",
            &[&json!("ask")],
            policy["relations"]["ask"].clone(),
        )?;
        for assignment in policy["studio_owners"].as_array().ok_or(INVALID)? {
            if assignment["principal"].is_null() {
                add(
                    "studio-oidc",
                    &[&assignment["issuer"], &assignment["subject"]],
                    assignment.clone(),
                )?;
            } else {
                add(
                    "studio-principal",
                    &[&assignment["principal"]],
                    assignment.clone(),
                )?;
            }
        }
        for binding in policy["bindings"].as_array().ok_or(INVALID)? {
            add(
                "transport-binding",
                &[&binding["from"], &binding["to"]],
                binding.clone(),
            )?;
        }
        Ok(subjects)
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
        self.commit(after, &self.admin_actor.clone(), "publish")
    }

    pub(super) fn set_deny(&mut self, member: &str, deny: bool) -> Result<Value> {
        let mut next = self.inputs()?;
        next.source["users"]
            .as_array()
            .and_then(|users| users.iter().find(|row| row["userName"] == member))
            .ok_or("unknown_member")?;
        let was_denied = next.deny.contains(member);
        if deny {
            next.deny.insert(member.into());
        } else {
            next.deny.remove(member);
        }
        if was_denied == deny {
            return Ok(json!({"revision":self.directory()?.0}));
        }
        self.commit(
            next,
            &self.admin_actor.clone(),
            if deny { "disable" } else { "enable" },
        )
    }

    pub(super) fn commit(&mut self, inputs: Inputs, actor: &str, action: &str) -> Result<Value> {
        let effective = inputs.effective()?;
        let (revision, before) = match self.saved_inputs()? {
            Some((revision, previous)) => {
                if self.directory()?.1.team != effective.team {
                    return Err(INVALID);
                }
                (
                    revision.checked_add(1).ok_or(UNAVAILABLE)?,
                    previous.subjects()?,
                )
            }
            None => (1, BTreeMap::new()),
        };
        let after = inputs.subjects()?;
        let keys: BTreeSet<_> = before.keys().chain(after.keys()).collect();
        let snapshot = serde_json::to_string(&effective).map_err(|_| INVALID)?;
        let data = serde_json::to_string(&inputs).map_err(|_| INVALID)?;
        let tx = sql(self.db.transaction())?;
        sql(tx.execute("INSERT INTO directory VALUES(1,?1,?2,?3) ON CONFLICT(singleton) DO UPDATE SET revision=excluded.revision,snapshot=excluded.snapshot,inputs=excluded.inputs",params![revision,snapshot,data]))?;
        {
            let mut insert = sql(tx.prepare("INSERT INTO entitlement(record) VALUES(?1)"))?;
            for subject in keys {
                let (before, after) = (before.get(subject), after.get(subject));
                if before != after {
                    let row = json!({"revision":revision,"actor":actor,"action":action,"subject":subject,"before":before,"after":after});
                    sql(insert.execute([row.to_string()]))?;
                }
            }
        }
        sql(tx.commit())?;
        Ok(json!({"revision":revision}))
    }

    pub(super) fn entitlements(&self, after: i64) -> Result<Value> {
        if after < 0 {
            return Err(INVALID);
        }
        // The row cursor is independent of the directory revision stored in each record.
        let row: Option<(i64, String)> = sql(self
            .db
            .query_row(
                "SELECT rowid,record FROM entitlement WHERE rowid>?1 ORDER BY rowid LIMIT 1",
                [after],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional())?;
        match row {
            Some((seq, row)) => {
                let row: Value = serde_json::from_str(&row).map_err(|_| UNAVAILABLE)?;
                Ok(json!({"entries":[row],"last":seq}))
            }
            None => Ok(json!({"entries":[],"last":null})),
        }
    }
}
