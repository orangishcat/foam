use super::RequestResult;
use crate::api::schoology::{account::SchoologyAccountConfig, html};
use crate::error::HandleError;
use crate::types::{folder::Folder, material::Material};
use log::info;
use std::{
    collections::{HashMap, HashSet},
    io,
};

pub mod courses;
pub mod grades;
pub mod materials;
pub mod submissions;

#[derive(Debug, Clone)]
pub struct CourseMaterial {
    pub id: String,
    pub title: String,
    pub body: String,
    pub material_type: String,
    pub location: Option<String>,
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

fn root_folder(folder_id: &str) -> CourseMaterial {
    CourseMaterial {
        id: folder_id.to_owned(),
        title: String::new(),
        body: String::new(),
        material_type: "folder".to_owned(),
        location: None,
    }
}

fn item_type(row: scraper::ElementRef) -> String {
    html::attr(row, "class")
        .split_whitespace()
        .find_map(|class| class.strip_prefix("type-"))
        .unwrap_or_default()
        .to_owned()
}

impl SchoologyAccountConfig {
    /// Fetch a complete Schoology material tree as a standardized folder.
    pub fn course(&self, course_id: &str, folder_id: &str) -> RequestResult<Folder> {
        info!("scraping Schoology course tree: course={course_id}, folder={folder_id}");
        let mut folder = self.scrape_folder(
            course_id,
            &root_folder(folder_id),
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
            &root_folder(folder_id),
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
            &root_folder("0"),
            &mut HashSet::new(),
            Some(&cached),
            posted,
            true,
        )?;
        folder.set_course_id(course_id);
        Ok(folder)
    }

    /// The immediate rows of a materials page: subfolders (`f-{id}`) and items (`n-{id}`).
    fn folder_items(&self, course_id: &str, folder_id: &str) -> RequestResult<Vec<CourseMaterial>> {
        let route = if folder_id == "0" {
            format!("/course/{course_id}/materials")
        } else {
            format!("/course/{course_id}/materials?f={folder_id}")
        };
        let page = html::parse(&self.internal_get_text(&route)?);
        let mut items = Vec::new();
        for row in html::select(page.root_element(), "tr[id^='f-'], tr[id^='n-']") {
            let row_id = html::attr(row, "id");
            if let Some(id) = row_id.strip_prefix("f-") {
                items.push(CourseMaterial {
                    id: id.to_owned(),
                    title: html::select_first(row, ".folder-title")
                        .map(html::text)
                        .unwrap_or_default(),
                    body: String::new(),
                    material_type: "folder".to_owned(),
                    location: None,
                });
            } else if let Some(id) = row_id.strip_prefix("n-") {
                // Documents and links have no item title; their file or link name is the title.
                let link = html::select_first(
                    row,
                    ".item-title a, .attachments-file-name a, .attachments-link a",
                );
                let location = link.map(|link| html::attr(link, "href"));
                let material_type = match location.as_deref() {
                    Some(location) if location.contains("/materials/link/view/") => {
                        "link".to_owned()
                    }
                    _ => item_type(row),
                };
                items.push(CourseMaterial {
                    id: id.to_owned(),
                    title: link
                        .map(|link| html::text_without(link, "infotip-content"))
                        .unwrap_or_default(),
                    body: html::select_first(row, ".item-body")
                        .map(html::inner_html)
                        .unwrap_or_default()
                        .trim()
                        .to_owned(),
                    material_type,
                    location,
                });
            }
        }
        Ok(items)
    }

    fn scrape_folder(
        &self,
        course_id: &str,
        folder: &CourseMaterial,
        visited: &mut HashSet<String>,
        cached: Option<&HashMap<(crate::types::material::MaterialType, String), Material>>,
        posted: &HashSet<String>,
        descend: bool,
    ) -> RequestResult<Folder> {
        crate::thread_manager::check_cancelled()?;
        if !visited.insert(folder.id.clone()) {
            return Err(io::Error::other(format!("course folder cycle at {}", folder.id)).into());
        }
        let items = self.folder_items(course_id, &folder.id)?;
        let mut result = Folder {
            id: folder.id.clone(),
            title: folder.title.clone(),
            body: folder.body.clone(),
            materials: Vec::with_capacity(items.len()),
        };
        for material in items {
            if material.material_type == "folder" {
                if descend {
                    let child = self.scrape_folder(
                        course_id,
                        &material,
                        visited,
                        cached,
                        posted,
                        true,
                    )?;
                    result.materials.push(Material::Folder(Box::new(child)));
                } else {
                    result.materials.push(Material::Folder(Box::new(Folder {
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
                    result.materials.push(value.clone());
                } else if posted.contains(&material.id) {
                    match self
                        .scrape_material(&material)
                        .handle_err(&format!("Fetching posted material {} failed", material.id))
                    {
                        Ok(Some(value)) => result.materials.push(value),
                        Ok(None) => {}
                        Err(_) => {}
                    }
                }
            } else if let Some(material) = self.scrape_material(&material)? {
                result.materials.push(material);
            }
        }
        Ok(result)
    }
}
