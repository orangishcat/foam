use super::RequestResult;
use crate::api::schoology::account::SchoologyAccountConfig;
use crate::error::HandleError;
use crate::types::{folder::Folder, material::Material};
use log::info;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io,
};

pub mod courses;
pub mod events;
pub mod grades;
pub mod materials;
pub mod submissions;
pub mod updates;
const API_ROOT: &str = "https://api.schoology.com/v1/courses";

#[derive(Debug, Clone)]
pub struct CourseMaterial {
    pub id: String,
    pub title: String,
    pub body: String,
    pub material_type: String,
    pub location: Option<String>,
}

#[derive(Deserialize)]
struct RawFolderResponse {
    #[serde(rename = "self")]
    self_folder: Value,
    #[serde(default, rename = "folder-item")]
    folder_items: Vec<Value>,
}

pub(crate) fn material_id(material: &Material) -> &str {
    match material {
        Material::Folder(m) => &m.id,
        Material::Assignment(m) => &m.id,
        Material::Document(m) => &m.id,
        Material::Assessment(m) => &m.id,
        Material::Link(m) => &m.id,
    }
}

impl CourseMaterial {
    fn from_raw(raw: Value) -> RequestResult<Self> {
        let id = raw
            .get("id")
            .and_then(scalar_as_string)
            .ok_or_else(|| io::Error::other("Schoology course material is missing an id"))?;
        Ok(Self {
            id,
            title: field(&raw, "title"),
            body: field(&raw, "body"),
            material_type: field(&raw, "type"),
            location: raw
                .get("location")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

fn field(value: &Value, name: &str) -> String {
    value
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}
fn scalar_as_string(value: &Value) -> Option<String> {
    match value {
        Value::String(v) => Some(v.clone()),
        Value::Number(v) => Some(v.to_string()),
        _ => None,
    }
}

impl SchoologyAccountConfig {
    /// Fetch a complete Schoology material tree as a standardized folder.
    pub fn course(&self, course_id: &str, folder_id: &str) -> RequestResult<Folder> {
        info!("scraping Schoology course tree: course={course_id}, folder={folder_id}");
        let mut folder = self.scrape_folder(
            course_id,
            folder_id,
            None,
            &mut HashSet::new(),
            None,
            &HashSet::new(),
            true,
        )?;
        folder.set_course_id(course_id);
        Ok(folder)
    }

    /// Fetch one folder's immediate materials without descending into subfolders.
    pub fn folder(&self, course_id: &str, folder_id: &str) -> RequestResult<Folder> {
        info!("scraping Schoology folder: course={course_id}, folder={folder_id}");
        let mut folder = self.scrape_folder(
            course_id,
            folder_id,
            None,
            &mut HashSet::new(),
            None,
            &HashSet::new(),
            false,
        )?;
        folder.set_course_id(course_id);
        Ok(folder)
    }

    /// Refresh placement and fetch only notified materials absent from the cache.
    pub fn hierarchy(
        &self,
        course_id: &str,
        existing: &[Material],
        posted: &HashSet<String>,
    ) -> RequestResult<Folder> {
        let cached = existing
            .iter()
            .map(|m| {
                (
                    (
                        crate::types::material::MaterialType::from(m),
                        material_id(m).to_owned(),
                    ),
                    m.clone(),
                )
            })
            .collect();
        let mut folder = self.scrape_folder(
            course_id,
            "0",
            None,
            &mut HashSet::new(),
            Some(&cached),
            posted,
            true,
        )?;
        folder.set_course_id(course_id);
        Ok(folder)
    }

    fn scrape_folder(
        &self,
        course_id: &str,
        folder_id: &str,
        url: Option<&str>,
        visited: &mut HashSet<String>,
        cached: Option<&HashMap<(crate::types::material::MaterialType, String), Material>>,
        posted: &HashSet<String>,
        descend: bool,
    ) -> RequestResult<Folder> {
        crate::thread_manager::check_cancelled()?;
        if !visited.insert(folder_id.to_owned()) {
            return Err(io::Error::other(format!("course folder cycle at {folder_id}")).into());
        }
        let fallback_url = format!("{API_ROOT}/{course_id}/folder/{folder_id}");
        let raw: RawFolderResponse = self.api_get(url.unwrap_or(&fallback_url))?;
        let meta = CourseMaterial::from_raw(raw.self_folder)?;
        let mut folder = Folder {
            id: meta.id,
            title: meta.title,
            body: meta.body,
            materials: Vec::with_capacity(raw.folder_items.len()),
        };
        for item in raw.folder_items {
            let material = CourseMaterial::from_raw(item)?;
            if material.material_type == "folder" {
                if descend {
                    let child = self.scrape_folder(
                        course_id,
                        &material.id,
                        material.location.as_deref(),
                        visited,
                        cached,
                        posted,
                        true,
                    )?;
                    folder.materials.push(Material::Folder(Box::new(child)));
                } else {
                    folder.materials.push(Material::Folder(Box::new(Folder {
                        id: material.id,
                        title: material.title,
                        body: material.body,
                        materials: Vec::new(),
                    })));
                }
            } else if let Some(cached) = cached {
                use crate::types::material::MaterialType;
                let kinds: &[MaterialType] = match material.material_type.as_str() {
                    "assignment" => &[MaterialType::Assignment],
                    "document" => &[MaterialType::Document, MaterialType::Link],
                    "link" => &[MaterialType::Link],
                    "assessment" | "test/quiz" | "quiz" => &[MaterialType::Assessment],
                    _ => &[],
                };
                if let Some(value) = kinds
                    .iter()
                    .find_map(|kind| cached.get(&(*kind, material.id.clone())))
                {
                    folder.materials.push(value.clone());
                } else if posted.contains(&material.id) {
                    match self
                        .scrape_material(&material)
                        .handle_err(&format!("Fetching posted material {} failed", material.id))
                    {
                        Ok(Some(value)) => folder.materials.push(value),
                        Ok(None) => {}
                        Err(_) => {}
                    }
                }
            } else {
                if let Some(material) = self.scrape_material(&material)? {
                    folder.materials.push(material);
                }
            }
        }
        Ok(folder)
    }
}
