//! Explicit App Group requests only. Never infer account changes from an untrusted IPA.
use super::developer::DeveloperClient;
use plist::{Dictionary, Value};
use ql_types::{ErrorCode, QlError};
use reqwest::header::HeaderMap;
use std::collections::BTreeMap;

fn invalid() -> QlError {
    QlError::new(
        ErrorCode::AppleGrandSlamUnavailable,
        "Could not verify the team's App Groups. No further changes were requested.",
        false,
    )
}

pub fn validate(names: &[String]) -> Result<(), QlError> {
    let mut seen = std::collections::HashSet::new();
    if names.len() > 32
        || names.iter().any(|name| {
            !name.starts_with("group.")
                || name.len() > 255
                || name.split('.').any(|part| {
                    part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                || !seen.insert(name.to_ascii_lowercase())
        })
    {
        return Err(QlError::new(
            ErrorCode::ConfigInvalid,
            "Enter distinct App Group identifiers starting with group.",
            false,
        ));
    }
    Ok(())
}

pub fn check_grant(xml: Option<&str>, names: &[String]) -> Result<(), QlError> {
    let grants: Dictionary =
        plist::from_bytes(xml.ok_or_else(invalid)?.as_bytes()).map_err(|_| invalid())?;
    let list = grants
        .get("com.apple.security.application-groups")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if !names
        .iter()
        .all(|n| list.iter().any(|v| v.as_string() == Some(n.as_str())))
    {
        return Err(invalid());
    }
    Ok(())
}

fn group(row: &Value) -> Result<(String, String), QlError> {
    let row = row.as_dictionary().ok_or_else(invalid)?;
    let field = |key: &str| {
        row.get(key)
            .and_then(Value::as_string)
            .filter(|x| !x.is_empty())
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    Ok((
        field("identifier")?.to_ascii_lowercase(),
        field("applicationGroup")?,
    ))
}

fn inventory(reply: &Dictionary) -> Result<BTreeMap<String, String>, QlError> {
    let mut result = BTreeMap::new();
    for row in reply
        .get("applicationGroupList")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?
    {
        let (name, id) = group(row)?;
        if result.insert(name, id).is_some() {
            return Err(invalid());
        }
    }
    Ok(result)
}

impl DeveloperClient {
    pub(crate) async fn assign_groups(
        &self,
        team: &str,
        app: &str,
        names: &[String],
        headers: &HeaderMap,
    ) -> Result<(), QlError> {
        validate(names)?;
        if names.is_empty() {
            return Ok(());
        }
        let mut request = Dictionary::new();
        request.insert("teamId".into(), team.into());
        let known = inventory(
            &self
                .send_qh65b2("ios/listApplicationGroups", request.clone(), headers)
                .await?,
        )?;
        let mut ids = Vec::new();
        for name in names {
            let normalized = name.to_ascii_lowercase();
            let id = if let Some(id) = known.get(&normalized) {
                id.clone()
            } else {
                let mut create = request.clone();
                create.insert("identifier".into(), name.clone().into());
                create.insert("name".into(), name.replace(['.', '-'], " ").into());
                let reply = self
                    .send_qh65b2("ios/addApplicationGroup", create, headers)
                    .await?;
                let (actual, id) = group(reply.get("applicationGroup").ok_or_else(invalid)?)?;
                if actual != normalized {
                    return Err(invalid());
                }
                id
            };
            ids.push(Value::String(id));
        }
        request.insert("appIdId".into(), app.into());
        request.insert("applicationGroups".into(), Value::Array(ids));
        self.send_qh65b2("ios/assignApplicationGroupToAppId", request, headers)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_must_grant_every_requested_group() {
        let xml = r#"<plist version="1.0"><dict><key>com.apple.security.application-groups</key><array><string>group.a</string></array></dict></plist>"#;
        assert!(check_grant(Some(xml), &["group.a".into()]).is_ok());
        assert!(check_grant(Some(xml), &["group.a".into(), "group.b".into()]).is_err());
        assert!(check_grant(None, &["group.a".into()]).is_err());
    }
    #[test]
    fn validate_before_registration() {
        for bad in ["test", "group.", "group..example", "group.*", "group.a/b"] {
            assert!(validate(&[bad.into()]).is_err());
        }
        assert!(validate(&["group.a".into(), "group.A".into()]).is_err());
        assert!(validate(&["group.example.app".into()]).is_ok());
    }
    #[test]
    fn incomplete_inventory_never_means_empty() {
        let mut d = Dictionary::new();
        assert!(inventory(&d).is_err());
        let mut row = Dictionary::new();
        row.insert("identifier".into(), "group.Example".into());
        row.insert("applicationGroup".into(), "fixture".into());
        d.insert(
            "applicationGroupList".into(),
            Value::Array(vec![row.clone().into()]),
        );
        assert_eq!(
            inventory(&d)
                .ok()
                .and_then(|m| m.get("group.example").cloned())
                .as_deref(),
            Some("fixture")
        );
        d.insert(
            "applicationGroupList".into(),
            Value::Array(vec![row.into(), Value::Boolean(false)]),
        );
        assert!(inventory(&d).is_err());
    }
}
