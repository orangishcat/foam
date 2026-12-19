use super::{CourseMaterial, types};
use crate::api::schoology::{RequestResult, account::SchoologyAccountConfig, html};
use log::info;
use std::io;

impl SchoologyAccountConfig {
    /// Scrapes a link. The page heading links through Schoology's redirector, whose
    /// `path` parameter holds the target URL.
    pub fn scrape_link(
        &self,
        material: &CourseMaterial,
    ) -> RequestResult<crate::types::link::Link> {
        let location = material.location.as_deref().unwrap_or_default();
        info!("scraping Schoology link: {location}");
        let page = html::parse(&self.internal_get_text(location)?);
        let root = page.root_element();
        let href = html::select_first(root, "h1.page-title a")
            .map(|link| html::attr(link, "href"))
            .unwrap_or_default();
        let base = reqwest::Url::parse("https://schoology.com")
            .map_err(|error| io::Error::other(error.to_string()))?;
        let url = base
            .join(&href)
            .ok()
            .and_then(|target| {
                target
                    .query_pairs()
                    .find(|(key, _)| key == "path")
                    .map(|(_, value)| value.into_owned())
            })
            .unwrap_or(href)
            .replace("&amp;", "&");
        Ok(crate::types::link::Link {
            id: material.id.clone(),
            title: types::title(material, root),
            url,
            course_fid: 0,
            available: true,
            published: true,
            attachments: types::attachments(root),
            display_inline: false,
        })
    }
}
