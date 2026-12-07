use anyhow;
use rusqlite::ToSql;
use slint::{ComponentHandle, ModelRc, VecModel};

use super::state::State;
use crate::{
    AppWindow, CourseUpdate, UpdatesUi, database, types::update::Update, ui,
};

impl State for UpdatesState {
    fn sync_ui(&self, ui: &AppWindow) -> anyhow::Result<()> {
        let global = ui.global::<UpdatesUi>();
        let rows = match updates(&global.get_query(), global.get_limit()) {
            Ok(rows) => rows,
            Err(err) => {
                global.set_error("Could not load course updates. Try again.".into());
                global.set_updates(ModelRc::default());
                return Err(err);
            }
        };
        global.set_error("".into());
        let models = rows
            .iter()
            .map(|(update, course)| ui_update(update, course))
            .collect::<Vec<_>>();
        global.set_updates(ModelRc::new(VecModel::from(models)));
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct UpdatesState {}

impl UpdatesState {
    pub fn init_ui(&self, ui: &AppWindow) {
        let global = ui.global::<UpdatesUi>();
        let weak = ui.as_weak();
        global.on_search(move |query| {
            let Some(ui) = weak.upgrade() else { return };
            let global = ui.global::<UpdatesUi>();
            global.set_query(query);
            global.set_limit(100);
            ui::sync_ui();
        });
        let weak = ui.as_weak();
        global.on_load_more(move || {
            let Some(ui) = weak.upgrade() else { return };
            let global = ui.global::<UpdatesUi>();
            global.set_limit(global.get_limit() + 100);
            ui::sync_ui();
        });
    }
}

fn ui_update(update: &Update, course: &str) -> CourseUpdate {
    CourseUpdate {
        id: (&update.id).into(),
        body: (&update.body).into(),
        author: (&update.author).into(),
        course: course.into(),
        created: update.created.format("%b %e, %Y %l:%M %p").to_string().into(),
        likes: update.likes as i32,
        num_comments: update.num_comments as i32,
    }
}

fn updates(query: &str, limit: i32) -> anyhow::Result<Vec<(Update, String)>> {
    let terms = query.split_whitespace().collect::<Vec<_>>();
    let mut conditions = Vec::with_capacity(terms.len());
    for index in 1..=terms.len() {
        conditions.push(format!(
            "(instr(lower(u.body), lower(?{index})) > 0
              OR instr(lower(u.author), lower(?{index})) > 0
              OR instr(lower(COALESCE(c.course_title, 'Unknown course')), lower(?{index})) > 0)"
        ));
    }
    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    let limit_index = terms.len() + 1;
    let sql = format!(
        "SELECT u.*, COALESCE(c.course_title, 'Unknown course') AS display_course
         FROM updates u LEFT JOIN courses c ON u.course_id = c.course_id
         {where_clause}
         ORDER BY julianday(u.created) DESC LIMIT ?{limit_index}"
    );
    let mut params = terms
        .iter()
        .map(|term| term as &dyn ToSql)
        .collect::<Vec<_>>();
    params.push(&limit);
    database::from_sql_map(sql, &params, |row| {
        Ok((
            serde_rusqlite::from_row::<Update>(row)?,
            row.get::<_, String>("display_course")?,
        ))
    })
}
