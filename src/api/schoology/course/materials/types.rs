use scraper::ElementRef;

use super::super::CourseMaterial;
use crate::{
    api::schoology::html,
    types::attachment::{AttachmentFiles, Attachments, FileAttachment},
};

/// The folder listing title, or the page heading for materials reached without a listing.
pub fn title(material: &CourseMaterial, root: ElementRef) -> String {
    if !material.title.is_empty() {
        return material.title.clone();
    }
    html::select_first(root, "h1.page-title")
        .map(|heading| html::text_without(heading, "content-top-below-title"))
        .unwrap_or_default()
}

/// Attachments on a Schoology page. Each file links to `/attachment/{id}/source/{md5}.{ext}`.
pub fn attachments(root: ElementRef) -> Attachments {
    let file = html::select(root, ".attachments-file-name")
        .into_iter()
        .filter_map(|name| {
            let link = html::select_first(name, "a[href*='/source/']")?;
            let download_path = html::attr(link, "href");
            let id = download_path
                .strip_prefix("/attachment/")?
                .split('/')
                .next()?
                .to_owned();
            let (md5_checksum, extension) = download_path
                .rsplit_once("/source/")?
                .1
                .rsplit_once('.')
                .map(|(md5, extension)| (md5.to_owned(), extension.to_owned()))
                .unwrap_or_default();
            let filename = html::text_without(link, "infotip-content");
            Some(FileAttachment {
                id,
                attachment_type: "file".to_owned(),
                title: filename.clone(),
                filename,
                filesize: html::select_first(name, ".attachments-file-size")
                    .map(|size| html::parse_size(&html::text(size)))
                    .unwrap_or_default(),
                md5_checksum,
                timestamp: Default::default(),
                filemime: String::new(),
                download_path,
                extension,
            })
        })
        .collect();
    Attachments {
        files: AttachmentFiles { file },
    }
}
