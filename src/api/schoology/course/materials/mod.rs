use crate::api::schoology::account::SchoologyAccountConfig;
use log::{info, warn};

use super::CourseMaterial;
use crate::{api::schoology::RequestResult, types::material::Material};

pub mod assessment;
pub mod assignment;
pub mod document;
pub mod link;
pub mod types;

impl SchoologyAccountConfig {
    /// Fetch and coerce a Schoology material into the provider-independent model.
    /// Materials the account cannot open are skipped rather than failing the whole tree.
    pub fn scrape_material(&self, material: &CourseMaterial) -> RequestResult<Option<Material>> {
        let material_type = material.material_type.as_str();
        crate::thread_manager::check_cancelled()?;
        info!(
            "scraping Schoology material: id={}, type={material_type}",
            material.id
        );

        let scraped = match material_type {
            "assignment" => self.scrape_assignment(material).map(Material::Assignment),
            "document" => self.scrape_document(material),
            "assessment" | "test/quiz" | "quiz" => {
                self.scrape_assessment(material).map(Material::Assessment)
            }
            "link" => self.scrape_link(material).map(Material::Link),
            _ => {
                warn!("skipping unsupported Schoology material type: {material_type}");
                return Ok(None);
            }
        };
        match scraped {
            Ok(material) => Ok(Some(material)),
            Err(error)
                if error
                    .downcast_ref::<reqwest::Error>()
                    .and_then(reqwest::Error::status)
                    .is_some_and(|status| {
                        status == reqwest::StatusCode::FORBIDDEN
                            || status == reqwest::StatusCode::NOT_FOUND
                    }) =>
            {
                warn!("skipping inaccessible Schoology material {}: {error}", material.id);
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}
