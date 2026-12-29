use mimir_data::schema::Column;

/// What a person picked on the columns `was`, which a fresh read of the
/// cells can't know, kept on `known`: the column that says when each row
/// happened.
pub fn keep_picks(mut known: Vec<Column>, was: &[Column]) -> Vec<Column> {
    for w in was.iter().filter(|w| w.when) {
        match known.iter_mut().find(|c| c.name == w.name) {
            Some(c) => c.when = true,
            None => known.push(Column {
                name: w.name.clone(),
                when: true,
                ..Column::default()
            }),
        }
    }
    known
}
