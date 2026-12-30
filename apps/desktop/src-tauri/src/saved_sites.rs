//! An explicit, per-Vault list of user-pinned origins. Never a passive log of
//! URLs. No access to cookies, page data, files or network. Not a grant.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use unoone_vault_core::{Record, RecordType, Vault};
const ID: &str = "8dddd58b-2ebe-4905-944a-436531331ded";
const KIND: &str = "unoone.explicit_origins.v1";
const ERR: &str = "Site list unavailable. No automatic reset or retry.";
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    List,
    Save { revision: String, origin: String },
    Remove { revision: String, origin: String },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sites {
    kind: String,
    owner: String,
    revision: String,
    origins: Vec<String>,
}
fn valid(s: &str) -> bool {
    s.len() <= 280
        && reqwest::Url::parse(s).is_ok_and(|u| {
            u.scheme() == "https"
                && u.username().is_empty()
                && u.password().is_none()
                && u.host_str().is_some()
                && u.origin().ascii_serialization() == s
        })
}
pub(crate) fn apply(
    v: &mut Vault,
    r: Request,
    epoch: u64,
    observed: Option<&str>,
) -> Result<Value, &'static str> {
    if !v.is_unlocked() {
        return Err(ERR);
    }
    let owner = v.vault_id().ok_or(ERR)?.to_owned();
    let path = v
        .vault_root()
        .join("VAULT/records")
        .join(format!("{ID}.enc.json"));
    let mut sites: Sites = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.len() < 65536 => {
            let (record, b) = v.read_record(ID).map_err(|_| ERR)?;
            if record.tombstone
                || record.record_type != RecordType::ContextSnapshot
                || b.len() > 16000
            {
                return Err(ERR);
            }
            serde_json::from_slice(&b).map_err(|_| ERR)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Sites {
            kind: KIND.into(),
            owner: owner.clone(),
            revision: "empty".into(),
            origins: vec![],
        },
        _ => return Err(ERR),
    };
    if sites.owner != owner
        || sites.kind != KIND
        || sites.origins.len() > 32
        || sites.origins.iter().any(|x| !valid(x))
    {
        return Err(ERR);
    }
    let revision = |s: &Sites| {
        use sha2::Digest;
        format!(
            "{:x}",
            sha2::Sha256::digest(format!("{}:{}:{}", s.owner, epoch, s.revision).as_bytes())
        )
    };
    let mut changed = false;
    match r {
        Request::List => (),
        Request::Save {
            revision: expected,
            origin,
        } => {
            if expected != revision(&sites) || !valid(&origin) || observed != Some(origin.as_str())
            {
                return Err("Page or site list changed. Review again.");
            }
            if !sites.origins.contains(&origin) {
                if sites.origins.len() >= 32 {
                    return Err("Remove a saved site first.");
                }
                sites.origins.push(origin);
                changed = true
            }
        }
        Request::Remove {
            revision: expected,
            origin,
        } => {
            if expected != revision(&sites) || !sites.origins.contains(&origin) {
                return Err(ERR);
            }
            sites.origins.retain(|x| x != &origin);
            changed = true
        }
    }
    if changed {
        sites.revision = uuid::Uuid::new_v4().to_string();
        let mut rec = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
        rec.record_id = ID.into();
        let data = serde_json::to_vec(&sites).map_err(|_| ERR)?;
        v.write_record(rec, &data).map_err(|_| ERR)?;
        let (check, after) = v.read_record(ID).map_err(|_| ERR)?;
        if check.tombstone || after != data {
            return Err(ERR);
        }
    }
    Ok(json!({"revision":revision(&sites),"origins":sites.origins}))
}
#[test]
fn no_link_secrets() {
    for s in [
        "https://a.example/path",
        "https://a.example?q=token",
        "https://u@a.example",
        "https://a.example#hash",
        "http://a.example",
    ] {
        assert!(!valid(s));
    }
    assert!(valid("https://a.example"));
}
#[test]
fn vault_scope_receipt_and_revoke() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("v");
    let pin = b"fixture-not-a-live-vault";
    Vault::create(&root, pin).unwrap();
    let open = || {
        let mut v = Vault::open(&root).unwrap();
        v.unlock(pin).unwrap();
        v
    };
    let mut v = open();
    let site = "https://travel.example";
    let revision = apply(&mut v, Request::List, 2, None).unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let request = || Request::Save {
        revision: revision.clone(),
        origin: site.into(),
    };
    assert!(apply(&mut v, request(), 3, Some(site)).is_err());
    assert!(apply(&mut v, request(), 2, Some("https://other.example")).is_err());
    let saved = apply(&mut v, request(), 2, Some(site)).unwrap();
    assert!(apply(&mut v, request(), 2, Some(site)).is_err());
    v.lock().unwrap();
    assert!(apply(&mut v, Request::List, 2, None).is_err());
    drop(v);
    let mut v = open();
    let state = apply(&mut v, Request::List, 4, None).unwrap();
    assert_eq!(state["origins"], json!([site]));
    assert_ne!(saved["revision"], state["revision"]);
    let removed = apply(
        &mut v,
        Request::Remove {
            revision: state["revision"].as_str().unwrap().into(),
            origin: site.into(),
        },
        4,
        None,
    )
    .unwrap();
    assert_eq!(removed["origins"], json!([]));
}
