//! Protocol limits (`docs/design.md` section 6.3).

use crate::view::{Action, ActionKind, Detail, FieldKind, Form, ListItem, View};

pub const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_LIST_ITEMS: usize = 20_000;
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_ACTIONS: usize = 16;
pub const MAX_METADATA: usize = 32;
pub const MAX_FORM_FIELDS: usize = 32;
pub const MAX_SELECT_OPTIONS: usize = 256;

/// Checks a plugin view against the limits; returns a message for the user.
///
/// # Errors
///
/// Returns a description of the first limit the view exceeds.
pub fn check_view(view: &View) -> Result<(), String> {
    match view {
        View::List(list) => {
            if list.items.len() > MAX_LIST_ITEMS {
                return Err(format!(
                    "{} list items exceed the limit of {MAX_LIST_ITEMS}",
                    list.items.len()
                ));
            }
            text("empty text", list.empty_text.as_deref().unwrap_or_default())?;
            list.items.iter().try_for_each(item)
        }
        View::Detail(detail) => {
            text("title", &detail.title)?;
            details(&detail.detail)?;
            actions(&detail.actions)
        }
    }
}

fn item(item: &ListItem) -> Result<(), String> {
    text("item id", &item.id)?;
    text("title", &item.title)?;
    text("subtitle", item.subtitle.as_deref().unwrap_or_default())?;
    if item.accessories.len() > MAX_METADATA {
        return Err(format!("item {} has too many accessories", item.id));
    }
    item.accessories
        .iter()
        .try_for_each(|accessory| text("accessory", accessory))?;
    if let Some(detail) = &item.detail {
        details(detail)?;
    }
    actions(&item.actions)
}

fn details(detail: &Detail) -> Result<(), String> {
    text("detail body", &detail.body)?;
    if detail.metadata.len() > MAX_METADATA {
        return Err("detail has too many metadata entries".to_owned());
    }
    detail.metadata.iter().try_for_each(|(key, value)| {
        text("metadata key", key)?;
        text("metadata value", value)
    })
}

fn actions(actions: &[Action]) -> Result<(), String> {
    if actions.len() > MAX_ACTIONS {
        return Err(format!(
            "{} actions exceed the limit of {MAX_ACTIONS}",
            actions.len()
        ));
    }
    actions.iter().try_for_each(|action| {
        text("action id", &action.id)?;
        text("action title", &action.title)?;
        match &action.kind {
            ActionKind::Form { form } => check_form(form),
            _ => Ok(()),
        }
    })
}

fn check_form(form: &Form) -> Result<(), String> {
    text("form id", &form.id)?;
    text("form title", &form.title)?;
    text(
        "form description",
        form.description.as_deref().unwrap_or_default(),
    )?;
    text("submit title", &form.submit_title)?;
    text(
        "secondary title",
        form.secondary_title.as_deref().unwrap_or_default(),
    )?;
    text(
        "secondary id",
        form.secondary_id.as_deref().unwrap_or_default(),
    )?;
    if form.fields.len() > MAX_FORM_FIELDS {
        return Err(format!(
            "{} form fields exceed the limit of {MAX_FORM_FIELDS}",
            form.fields.len()
        ));
    }
    form.fields.iter().try_for_each(|field| {
        text("field id", &field.id)?;
        text("field label", &field.label)?;
        text("field info", field.info.as_deref().unwrap_or_default())?;
        match &field.kind {
            FieldKind::Text { value, placeholder } => {
                text("field value", value)?;
                text("field placeholder", placeholder)
            }
            FieldKind::Password { placeholder } => text("field placeholder", placeholder),
            FieldKind::Checkbox { .. } => Ok(()),
            FieldKind::Select { options, value } => {
                if options.len() > MAX_SELECT_OPTIONS {
                    return Err(format!("field {} has too many options", field.id));
                }
                text("field value", value)?;
                options.iter().try_for_each(|option| {
                    text("option value", &option.value)?;
                    text("option title", &option.title)
                })
            }
        }
    })
}

fn text(field: &str, value: &str) -> Result<(), String> {
    if value.len() > MAX_TEXT_BYTES {
        Err(format!(
            "{field} of {} bytes exceeds the limit of {MAX_TEXT_BYTES}",
            value.len()
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_ACTIONS, MAX_LIST_ITEMS, MAX_TEXT_BYTES, check_view};
    use crate::view::{Action, ListItem, ListView, View};

    fn list(items: Vec<ListItem>) -> View {
        View::List(ListView {
            items,
            ..ListView::default()
        })
    }

    #[test]
    fn accepts_views_within_limits() {
        let items = vec![ListItem::default(); MAX_LIST_ITEMS];
        assert!(check_view(&list(items)).is_ok());
    }

    #[test]
    fn rejects_each_kind_of_excess() {
        assert!(check_view(&list(vec![ListItem::default(); MAX_LIST_ITEMS + 1])).is_err());
        let long = ListItem {
            title: "x".repeat(MAX_TEXT_BYTES + 1),
            ..ListItem::default()
        };
        assert!(check_view(&list(vec![long])).is_err());
        let busy = ListItem {
            actions: vec![Action::copy("x"); MAX_ACTIONS + 1],
            ..ListItem::default()
        };
        assert!(check_view(&list(vec![busy])).is_err());
    }

    #[test]
    fn forms_are_checked_inside_actions() {
        use crate::view::{Form, FormField};
        let form = |fields| Form {
            id: "f".to_owned(),
            fields,
            ..Form::default()
        };
        let ok = ListItem {
            actions: vec![Action::form(
                "edit",
                "Edit",
                form(vec![FormField::text("a", "A", "")]),
            )],
            ..ListItem::default()
        };
        assert!(check_view(&list(vec![ok])).is_ok());
        let crowded = ListItem {
            actions: vec![Action::form(
                "edit",
                "Edit",
                form(vec![
                    FormField::text("a", "A", "");
                    super::MAX_FORM_FIELDS + 1
                ]),
            )],
            ..ListItem::default()
        };
        assert!(check_view(&list(vec![crowded])).is_err());
    }

    #[test]
    fn form_json_is_flat_and_values_untagged() {
        use crate::view::{FieldValue, FormField, FormValues};
        let field = FormField::text("url", "URL", "https://x").required();
        let json = serde_json::to_value(&field).unwrap();
        assert_eq!(json["kind"], "text");
        assert_eq!(json["value"], "https://x");
        let values: FormValues =
            serde_json::from_str(r#"{"url":"https://x","open":true}"#).unwrap();
        assert_eq!(values["url"], FieldValue::Text("https://x".to_owned()));
        assert!(values["open"].as_bool());
    }
}
