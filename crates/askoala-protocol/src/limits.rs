//! Protocol limits (`docs/design.md` section 6.3).

use crate::view::{Action, Detail, ListItem, View};

pub const MAX_MESSAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_LIST_ITEMS: usize = 20_000;
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_ACTIONS: usize = 16;
pub const MAX_METADATA: usize = 32;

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
        text("action title", &action.title)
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
}
