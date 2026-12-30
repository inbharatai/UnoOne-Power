use super::{choices::*, *};
type Shared = Arc<Mutex<Option<Vault>>>;
const SLOT: &str = "owner-default-";
static WRITES: Mutex<()> = Mutex::new(());

fn namespace(owner: &str) -> String {
    format!("{owner}:reply-defaults-v1")
}
fn current(vault: &Shared, owner: &str) -> bool {
    vault.lock().is_ok_and(|g| {
        g.as_ref()
            .is_some_and(|v| v.is_unlocked() && v.vault_id() == Some(owner))
    })
}
fn checked(owner: &str, key: &str, record: MemoryRecord) -> Result<PreferenceView, String> {
    let mut view = view_from(&record);
    let (stored_key, stored_value) = parse(&view.content).ok_or("Invalid reply default")?;
    if record.attributes.get("choice_key").map(String::as_str) != Some(stored_key)
        || record.attributes.get("choice_value").map(String::as_str) != Some(stored_value)
        || record.namespace != namespace(owner)
        || record.scope != MemoryScope::Preferences
        || record.id != format!("{SLOT}{key}")
        || view.source != SOURCE
        || view.origin.is_some()
        || stored_key != key
        || chrono::DateTime::parse_from_rfc3339(&view.saved_at).is_err()
    {
        return Err("Invalid reviewed preference".into());
    }
    // The view token binds confirmation to the owner and exact saved choice.
    view.pref_id = format!(
        "{SLOT}{key}-{}",
        hex64(&format!("{owner}\0{}\0{}", view.content, view.saved_at))
    );
    Ok(view)
}
fn read(
    plane: &PaiVaultMemoryProvider,
    owner: &str,
    key: &str,
) -> Result<Option<PreferenceView>, String> {
    plane
        .retrieve(
            MemoryScope::Preferences,
            &namespace(owner),
            &format!("{SLOT}{key}"),
        )
        .map_err(|e| e.to_string())?
        .map(|r| checked(owner, key, r))
        .transpose()
}
pub(super) fn list(vault: Shared, owner: &str) -> Result<Vec<PreferenceView>, String> {
    let plane = provider(vault.clone())?;
    let mut rows = Vec::new();
    for key in KEYS {
        if let Some(row) = read(&plane, owner, key)? {
            rows.push(row)
        }
    }
    if !rows.is_empty() && !current(&vault, owner) {
        return Err("Vault changed".into());
    }
    Ok(rows)
}

fn change(
    vault: Shared,
    owner: &str,
    key: &str,
    expected: &str,
    content: Option<&str>,
) -> Result<Option<PreferenceView>, String> {
    if !KEYS.contains(&key) {
        return Err("Unknown preference key".into());
    }
    let _serial = WRITES.lock().map_err(|_| "Preference writer unavailable")?;
    // The main-window IPC holds the installation fence for this entire call.
    if !current(&vault, owner) {
        return Err("Vault changed".into());
    }
    let plane = provider(vault)?;
    let prior = read(&plane, owner, key)?;
    if prior.as_ref().map_or("new", |row| row.pref_id.as_str()) != expected {
        return Err("Preference changed. Refresh and review again.".into());
    }
    let id = format!("{SLOT}{key}");
    let Some(content) = content else {
        if prior.is_none()
            || !plane
                .delete(MemoryScope::Preferences, &namespace(owner), &id)
                .map_err(|e| e.to_string())?
        {
            return Err("Preference not found".into());
        }
        return Ok(None);
    };
    let mut record = preference_record(
        &namespace(owner),
        content,
        SOURCE,
        None,
        &crate::learning_sources::now_iso(),
    )?;
    record.id = id;
    let (_, value) = parse(content).ok_or("Unsupported reply preference")?;
    record.attributes.insert("choice_key".into(), key.into());
    record
        .attributes
        .insert("choice_value".into(), value.into());
    let view = checked(owner, key, record.clone())?;
    if prior.is_some() {
        plane.update(record)
    } else {
        plane.store(record)
    }
    .map_err(|e| e.to_string())?;
    Ok(Some(view))
}
pub(super) fn save(vault: Shared, owner: &str, payload: &str) -> Result<PreferenceView, String> {
    let (expected, content) = payload.split_once('|').ok_or("Review a preference first")?;
    let (key, _) = parse(content).ok_or("Unsupported reply preference")?;
    change(vault, owner, key, expected, Some(content))?.ok_or_else(|| "Preference not saved".into())
}
pub(super) fn remove(vault: Shared, owner: &str, id: &str) -> Result<bool, String> {
    let (key, _) = id
        .strip_prefix(SLOT)
        .and_then(|s| s.split_once('-'))
        .ok_or("Unknown preference")?;
    change(vault, owner, key, id, None).map(|_| true)
}
pub(crate) fn constraints(
    vault: Shared,
    owner: &str,
    text: &str,
    language_selected: bool,
) -> Result<String, String> {
    let rows = list(vault, owner)?;
    Ok(resolve(
        rows.iter().map(|r| r.content.as_str()),
        text,
        language_selected,
    ))
}
