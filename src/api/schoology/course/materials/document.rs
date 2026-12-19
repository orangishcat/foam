use super::{CourseMaterial, types};
use crate::api::schoology::{RequestResult, account::SchoologyAccountConfig, html};
use crate::types::material::Material;
use log::info;

impl SchoologyAccountConfig {
    /// Scrapes a document's file attachments from its materials page.
    pub fn scrape_document(&self, material: &CourseMaterial) -> RequestResult<Material> {
        let location = material.location.as_deref().unwrap_or_default();
        info!("scraping Schoology document: {location}");
        let page = html::parse(&self.internal_get_text(location)?);
        let root = page.root_element();
        Ok(Material::Document(crate::types::document::Document {
            id: material.id.clone(),
            title: types::title(material, root),
            url: String::new(),
            course_fid: 0,
            attachments: types::attachments(root),
        }))
    }
}
