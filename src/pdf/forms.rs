use super::text::{Geometry, TextRect};
use anyhow::{Result, bail};
use pdfium_render::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FormFieldKind {
    Text,
    Checkbox,
    Radio,
    Combo,
    List,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct FormFieldInfo {
    pub page: usize,
    pub name: String,
    pub kind: FormFieldKind,
    pub value: String,
    pub checked: bool,
    pub options: Vec<String>,
    #[serde(skip)]
    pub bounds: Option<TextRect>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct FormFields {
    pub fields: Vec<FormFieldInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub(crate) struct FormFieldUpdate {
    pub name: String,
    pub value: Option<String>,
    pub checked: Option<bool>,
}

pub(crate) fn list(document: &PdfDocument<'_>) -> Vec<FormFieldInfo> {
    let mut fields = Vec::new();
    for (page_index, page) in document.pages().iter().enumerate() {
        let geometry = Geometry::of(&page).ok();
        for annotation in page.annotations().iter() {
            let bounds = geometry.as_ref().and_then(|geom| {
                let rect = annotation.bounds().ok()?;
                geom.rect(
                    rect.left().value,
                    rect.top().value,
                    rect.right().value,
                    rect.bottom().value,
                )
            });
            let Some(widget) = annotation.as_widget_annotation() else {
                continue;
            };
            let Some(field) = widget.form_field() else {
                continue;
            };
            let name = field.name().unwrap_or_default();
            if name.trim().is_empty() {
                continue;
            }
            let info = match field {
                PdfFormField::Text(text) => FormFieldInfo {
                    page: page_index + 1,
                    name,
                    kind: FormFieldKind::Text,
                    value: text.value().unwrap_or_default(),
                    checked: false,
                    options: Vec::new(),
                    bounds,
                },
                PdfFormField::Checkbox(box_field) => FormFieldInfo {
                    page: page_index + 1,
                    name,
                    kind: FormFieldKind::Checkbox,
                    value: String::new(),
                    checked: box_field.is_checked().unwrap_or(false),
                    options: Vec::new(),
                    bounds,
                },
                PdfFormField::RadioButton(radio) => FormFieldInfo {
                    page: page_index + 1,
                    name,
                    kind: FormFieldKind::Radio,
                    value: String::new(),
                    checked: radio.is_checked().unwrap_or(false),
                    options: Vec::new(),
                    bounds,
                },
                PdfFormField::ComboBox(combo) => FormFieldInfo {
                    page: page_index + 1,
                    name,
                    kind: FormFieldKind::Combo,
                    value: combo.value().unwrap_or_default(),
                    checked: false,
                    options: combo
                        .options()
                        .iter()
                        .filter_map(|option| option.label().cloned())
                        .collect(),
                    bounds,
                },
                PdfFormField::ListBox(list_box) => FormFieldInfo {
                    page: page_index + 1,
                    name,
                    kind: FormFieldKind::List,
                    value: list_box.value().unwrap_or_default(),
                    checked: false,
                    options: list_box
                        .options()
                        .iter()
                        .filter_map(|option| option.label().cloned())
                        .collect(),
                    bounds,
                },
                _ => continue,
            };
            fields.push(info);
        }
    }
    fields
}

pub(crate) fn apply(document: &mut PdfDocument<'_>, updates: &[FormFieldUpdate]) -> Result<usize> {
    let mut applied = 0;
    for page in document.pages().iter() {
        for mut annotation in page.annotations().iter() {
            let Some(widget) = annotation.as_widget_annotation_mut() else {
                continue;
            };
            let Some(field) = widget.form_field_mut() else {
                continue;
            };
            let name = field.name().unwrap_or_default();
            let Some(update) = updates.iter().find(|item| item.name == name) else {
                continue;
            };
            match field {
                PdfFormField::Text(text) => {
                    if let Some(value) = &update.value {
                        text.set_value(value)?;
                        applied += 1;
                    }
                }
                PdfFormField::Checkbox(box_field) => {
                    if let Some(checked) = update.checked {
                        box_field.set_checked(checked)?;
                        applied += 1;
                    }
                }
                PdfFormField::RadioButton(radio) if update.checked == Some(true) => {
                    radio.set_checked()?;
                    applied += 1;
                }
                _ => {}
            }
        }
    }
    if applied == 0 && !updates.is_empty() {
        bail!("No matching writable form fields were found in this PDF.");
    }
    Ok(applied)
}
