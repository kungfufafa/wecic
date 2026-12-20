use std::collections::BTreeMap;
use std::sync::LazyLock;

use laravel::Result;
use laravel::http::{Json, Request, Response};
use scraper::{ElementRef, Html, Selector};
use serde_json::{Map, Value, json};
use url::Url;

use super::{ENDED_SESSION, NO_SESSION, auth, failure, success, token};
use crate::config::portal::PortalConfig;
use crate::portal::{PortalClient, PortalConnection, PortalError};
use crate::snapshots::OfflineAccess;

static FORMS: LazyLock<Selector> = LazyLock::new(|| Selector::parse("form").unwrap());
static FIELDS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("input, textarea, select").unwrap());
static ALERTS: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(".alert, .error, .success, .message, .notification, .notif").unwrap()
});
const CURRENT: [&str; 4] = [
    "data[passwordold]",
    "passwordold",
    "old_password",
    "password_old",
];
const NEW: [&str; 3] = ["data[password]", "password", "new_password"];
const CONFIRM: [&str; 4] = [
    "data[konfirm]",
    "konfirm",
    "password_confirmation",
    "confirm_password",
];

struct Field {
    kind: String,
    value: String,
    required: bool,
}

struct PasswordForm {
    page: Url,
    action: Url,
    method: String,
    fields: BTreeMap<String, Field>,
}

fn clean<'a>(text: impl Iterator<Item = &'a str>) -> String {
    text.flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

async fn form(
    client: &PortalClient,
    connection: &PortalConnection,
) -> std::result::Result<PasswordForm, PortalError> {
    let (_, page) = client.endpoint("password_form")?;
    let html = connection
        .get(page.clone())
        .await?
        .text()
        .await
        .map_err(|_| PortalError::InvalidResponse)?;
    if login_page(&html) {
        return Err(PortalError::SessionExpired);
    }
    let document = Html::parse_document(&html);
    let element = password_form(&document).ok_or(PortalError::InvalidResponse)?;
    let action = if let Some(action) = element.attr("action").filter(|action| !action.is_empty()) {
        client.guard().resolve(action, &page)?
    } else {
        client.endpoint("password_submit")?.1
    };
    let method = element
        .attr("method")
        .unwrap_or("POST")
        .to_ascii_uppercase();
    Ok(PasswordForm {
        page,
        action,
        method,
        fields: form_fields(element),
    })
}

fn password_form(document: &Html) -> Option<ElementRef<'_>> {
    document
        .select(&FORMS)
        .find(|form| {
            let action = form.attr("action").unwrap_or_default().to_ascii_lowercase();
            let text = clean(form.text()).to_ascii_lowercase();
            action.contains("passwordact") || text.contains("password") || text.contains("konfirm")
        })
        .or_else(|| document.select(&FORMS).next())
}

fn form_fields(form: ElementRef<'_>) -> BTreeMap<String, Field> {
    let mut elements: Vec<_> = form.select(&FIELDS).collect();
    if form.child_elements().next().is_none()
        && form
            .parent()
            .and_then(ElementRef::wrap)
            .is_some_and(|parent| {
                matches!(
                    parent.value().name(),
                    "table" | "tbody" | "thead" | "tfoot" | "tr"
                )
            })
    {
        'table: for current in
            std::iter::once(form).chain(form.ancestors().filter_map(ElementRef::wrap))
        {
            if current.value().name() == "table" {
                break;
            }
            for sibling in current.next_siblings() {
                for element in std::iter::once(sibling)
                    .chain(sibling.descendants().skip(1))
                    .filter_map(ElementRef::wrap)
                {
                    match element.value().name() {
                        "form" => break 'table,
                        "input" | "textarea" | "select" => elements.push(element),
                        _ => {}
                    }
                }
            }
        }
    }
    elements
        .into_iter()
        .filter_map(|element| {
            let name = element
                .attr("name")
                .filter(|name| !name.trim().is_empty())?;
            let kind = element
                .attr("type")
                .unwrap_or(if element.value().name() == "select" {
                    "select"
                } else {
                    "text"
                })
                .to_ascii_lowercase();
            (!matches!(kind.as_str(), "submit" | "button" | "reset" | "file")).then(|| {
                (
                    name.to_owned(),
                    Field {
                        kind,
                        value: element.attr("value").unwrap_or_default().into(),
                        required: element.attr("required").is_some(),
                    },
                )
            })
        })
        .collect()
}

fn login_page(html: &str) -> bool {
    let html = html.to_ascii_lowercase();
    html.contains("txt_username") && html.contains("txt_password")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[laravel::test]
    async fn password_form_between_rows_keeps_hidden_and_password_inputs() {
        let document = Html::parse_document(
            r#"
            <form action="?act=cari"><input name="q"></form>
            <table>
                <tr><td>Ganti Password</td></tr>
                <form method="post" action="?act=passwordact">
                <input type="hidden" name="data[nim]" value="20990000001">
                <tr><td><input type="password" name="data[passwordold]" required></td></tr>
                <tr><td><input type="password" name="data[password]"></td></tr>
                <tr><td><input type="password" name="data[konfirm]"></td></tr>
                <tr><td><input type="submit" name="cmd" value="Simpan"></td></tr>
                </form>
                <tr><td><form><input name="unrelated"></form></td></tr>
            </table>
        "#,
        );
        let fields = form_fields(password_form(&document).unwrap());
        assert_eq!(fields.len(), 4);
        assert_eq!(fields["data[nim]"].value, "20990000001");
        assert!(fields[CURRENT[0]].required);
        assert_eq!(fields[NEW[0]].kind, "password");
        assert_eq!(fields[CONFIRM[0]].kind, "password");
    }
}

fn field_name<'a>(fields: &'a BTreeMap<String, Field>, names: &'a [&str]) -> &'a str {
    names
        .iter()
        .copied()
        .find(|name| fields.contains_key(*name))
        .or_else(|| {
            fields.keys().map(String::as_str).find(|field| {
                let field = field.to_ascii_lowercase();
                names.iter().any(|name| {
                    field.contains(
                        name.strip_prefix("data[")
                            .and_then(|name| name.strip_suffix(']'))
                            .unwrap_or(name),
                    )
                })
            })
        })
        .unwrap_or(names[0])
}

pub(crate) async fn inspect(request: Request) -> Result<Response> {
    let Some((session, token)) = token(&request) else {
        return Ok(failure(NO_SESSION, 401, false));
    };
    let config = laravel::config();
    let auth = auth::Auth::of(&request)?;
    let client = PortalClient::new(config.section::<PortalConfig>().clone())?;
    let result = async {
        let connection = auth
            .sessions
            .connection(&token)
            .await?
            .ok_or(PortalError::SessionExpired)?;
        form(&client, &connection).await
    }
    .await;
    match result {
        Ok(form) => {
            let fields: Map<_, _> = form.fields.iter().map(|(name, field)| (name.clone(), json!({
                "type":field.kind, "required":field.required, "has_value":!field.value.is_empty()
            }))).collect();
            let password_fields: Vec<_> = form
                .fields
                .keys()
                .filter(|name| {
                    let name = name.to_ascii_lowercase();
                    name.contains("password") || name.contains("konfirm")
                })
                .collect();
            Ok(success(
                "Password form metadata retrieved successfully",
                Some(json!({
                    "action_url":form.action.as_str(), "method":form.method, "fields":fields,
                    "password_fields":password_fields, "extracted_at":auth::date(laravel::now().timestamp())
                })),
                true,
            ))
        }
        Err(PortalError::SessionExpired) => {
            session.forget("campus_session_token");
            session.forget("campus_user_info");
            Ok(failure(ENDED_SESSION, 401, false))
        }
        Err(_) => Ok(failure("Gagal memuat form ubah password.", 500, false)),
    }
}

fn boolean_response(ok: bool, message: &str, data: Value, code: u16) -> Response {
    Response::new(Json(json!({
        "success": ok,
        "status": if ok {"success"} else {"error"},
        "message": message, "data":data,
        "meta":{"timestamp":auth::date(laravel::now().timestamp())}
    })))
    .with_status(code)
}

pub(crate) async fn change(mut request: Request) -> Result<Response> {
    let input = auth::input(&mut request).await?;
    let nested = input.get("data").and_then(Value::as_object);
    let mut errors = Map::new();
    let mut passwords = Vec::new();
    let mut first = None;
    for (name, aliases, nested_name, label, required) in [
        (
            "current_password",
            &["old_password", "passwordold"][..],
            "passwordold",
            "current password",
            "Password lama wajib diisi.",
        ),
        (
            "new_password",
            &["password"][..],
            "password",
            "new password",
            "Password baru wajib diisi.",
        ),
        (
            "new_password_confirmation",
            &["password_confirmation", "konfirm"][..],
            "konfirm",
            "new password confirmation",
            "Konfirmasi password baru wajib diisi.",
        ),
    ] {
        let bracket = format!("data[{nested_name}]");
        let value = input
            .get(name)
            .or_else(|| aliases.iter().find_map(|alias| input.get(*alias)))
            .or_else(|| nested.and_then(|data| data.get(nested_name)))
            .or_else(|| input.get(&bracket));
        let password = value.and_then(Value::as_str).unwrap_or_default();
        let error = if value.is_none_or(Value::is_null)
            || value
                .and_then(Value::as_str)
                .is_some_and(|value| value.trim().is_empty())
        {
            Some(required.to_owned())
        } else if !value.is_some_and(Value::is_string) {
            Some(format!("The {label} field must be a string."))
        } else if password.chars().count() > 255 {
            Some(format!(
                "The {label} field must not be greater than 255 characters."
            ))
        } else if name == "new_password" {
            if password.chars().count() < 6 {
                Some("Password baru minimal 6 karakter.".into())
            } else if input
                .get("new_password_confirmation")
                .or_else(|| input.get("password_confirmation"))
                .or_else(|| input.get("konfirm"))
                .or_else(|| nested.and_then(|data| data.get("konfirm")))
                .or_else(|| input.get("data[konfirm]"))
                .and_then(Value::as_str)
                != Some(password)
            {
                Some("Konfirmasi password baru tidak sesuai.".into())
            } else if passwords.first() == Some(&password) {
                Some("Password baru harus berbeda dari password lama.".into())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(error) = error {
            first.get_or_insert_with(|| error.clone());
            errors.insert(name.into(), json!([error]));
        }
        passwords.push(password);
    }
    if let Some(first) = first {
        return Ok(auth::invalid(errors, &first));
    }
    let Some((session, token)) = token(&request) else {
        return Ok(boolean_response(false, NO_SESSION, Value::Null, 401));
    };
    let config = laravel::config();
    let portal = config.section::<PortalConfig>();
    let client = PortalClient::new(portal.clone())?;
    let auth = auth::Auth::of(&request)?;
    let result = async {
        let connection = auth
            .sessions
            .connection(&token)
            .await?
            .ok_or(PortalError::SessionExpired)?;
        let form = form(&client, &connection).await?;
        let mut fields: BTreeMap<_, _> = form
            .fields
            .iter()
            .map(|(name, field)| (name.clone(), field.value.clone()))
            .collect();
        for (names, value) in [&CURRENT[..], &NEW[..], &CONFIRM[..]]
            .into_iter()
            .zip(&passwords)
        {
            fields.insert(field_name(&form.fields, names).into(), (*value).into());
        }
        let response = if form.method == "GET" {
            let mut url = form.action.clone();
            url.query_pairs_mut().extend_pairs(&fields);
            connection.get(url).await?
        } else {
            connection
                .post_form(form.action.clone(), &form.page, &fields)
                .await?
        };
        let html = response
            .text()
            .await
            .map_err(|_| PortalError::InvalidResponse)?;
        if login_page(&html) {
            return Err(PortalError::SessionExpired);
        }
        Ok(classify(&html, &form.action, fields.keys().collect()))
    }
    .await;
    match result {
        Ok((ok, message, data)) => {
            if ok {
                super::account::forget_passwords(&auth, &token).await;
                let offline = OfflineAccess::new(
                    portal.clone(),
                    auth.sessions.clone(),
                    config.app.key.as_deref(),
                );
                offline.remember_online(&token, passwords[1], None).await?;
            }
            Ok(boolean_response(
                ok,
                &message,
                data,
                if ok { 200 } else { 422 },
            ))
        }
        Err(PortalError::SessionExpired) => {
            session.forget("campus_session_token");
            session.forget("campus_user_info");
            Ok(boolean_response(false, ENDED_SESSION, Value::Null, 401))
        }
        Err(_) => Ok(boolean_response(
            false,
            "Gagal mengubah password.",
            Value::Null,
            500,
        )),
    }
}

fn classify(html: &str, action: &Url, sent_fields: Vec<&String>) -> (bool, String, Value) {
    let document = Html::parse_document(html);
    let mut alerts = Vec::new();
    for alert in document
        .select(&ALERTS)
        .map(|element| clean(element.text()))
    {
        if !alert.is_empty() && !alerts.contains(&alert) {
            alerts.push(alert)
        }
    }
    let text = clean(document.root_element().text()).to_ascii_lowercase();
    let failed = [
        "password lama salah",
        "password lama tidak",
        "konfirmasi",
        "tidak sesuai",
        "gagal",
        "error",
        "salah",
        "failed",
    ]
    .iter()
    .any(|needle| text.contains(needle));
    let ok = !failed
        && [
            "password berhasil",
            "berhasil",
            "sukses",
            "success",
            "disimpan",
            "tersimpan",
        ]
        .iter()
        .any(|needle| text.contains(needle));
    let message = match (failed, ok) {
        (true, _) => alerts
            .first()
            .cloned()
            .unwrap_or_else(|| "Password change failed.".into()),
        (_, true) => alerts
            .first()
            .cloned()
            .unwrap_or_else(|| "Password changed successfully.".into()),
        _ => "Password change status could not be determined. Please verify manually.".into(),
    };
    (
        ok,
        message,
        json!({"action_url":action.as_str(),"sent_fields":sent_fields,"alerts":alerts}),
    )
}
