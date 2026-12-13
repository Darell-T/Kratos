use kratos_protocol::Timestamp;
use rusqlite::Row;
use rusqlite::types::Type;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub(crate) fn from_stored_name<T: Copy>(
    all: impl IntoIterator<Item = T>,
    name_of: fn(T) -> &'static str,
    name: &str,
    index: usize,
    what: &str,
) -> rusqlite::Result<T> {
    all.into_iter()
        .find(|value| name_of(*value) == name)
        .ok_or_else(|| unreadable(index, format!("unknown {what} {name}")))
}

pub(crate) fn enum_column<T: Copy>(
    row: &Row<'_>,
    index: usize,
    all: impl IntoIterator<Item = T>,
    name_of: fn(T) -> &'static str,
    what: &str,
) -> rusqlite::Result<T> {
    let name: String = row.get(index)?;
    from_stored_name(all, name_of, &name, index, what)
}

pub(crate) fn optional_enum_column<T: Copy>(
    row: &Row<'_>,
    index: usize,
    all: impl IntoIterator<Item = T>,
    name_of: fn(T) -> &'static str,
    what: &str,
) -> rusqlite::Result<Option<T>> {
    row.get::<_, Option<String>>(index)?
        .map(|name| from_stored_name(all, name_of, &name, index, what))
        .transpose()
}

pub(crate) fn unreadable(index: usize, reason: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, Type::Text, reason.into())
}

pub(crate) fn timestamp_now() -> rusqlite::Result<Timestamp> {
    Timestamp::now().map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

pub(crate) fn optional_timestamp_column(
    row: &Row<'_>,
    index: usize,
    column: &str,
) -> rusqlite::Result<Option<Timestamp>> {
    row.get::<_, Option<String>>(index)?
        .map(|text| {
            Timestamp::try_from(text)
                .map_err(|error| unreadable(index, format!("column {column}: {error}")))
        })
        .transpose()
}

pub(crate) fn timestamp_column(
    row: &Row<'_>,
    index: usize,
    column: &str,
) -> rusqlite::Result<Timestamp> {
    optional_timestamp_column(row, index, column)?.ok_or(rusqlite::Error::InvalidColumnType(
        index,
        column.to_owned(),
        Type::Null,
    ))
}

pub(crate) fn to_column<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("protocol values serialize")
}

pub(crate) fn from_column<T: DeserializeOwned>(
    row: &Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<T>> {
    let Some(text) = row.get::<_, Option<String>>(index)? else {
        return Ok(None);
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|error| rusqlite::Error::FromSqlConversionFailure(index, Type::Text, error.into()))
}

pub(crate) fn required_column<T: DeserializeOwned>(
    row: &Row<'_>,
    index: usize,
) -> rusqlite::Result<T> {
    from_column(row, index)?.ok_or(rusqlite::Error::InvalidColumnType(
        index,
        "a JSON value".to_owned(),
        Type::Null,
    ))
}

#[cfg(test)]
mod tests {
    use kratos_protocol::{ApprovalDecision, Effort, Ownership, Permission, Provider};

    use super::*;

    fn reads_back<T: Copy + Eq + std::fmt::Debug, const N: usize>(
        all: [T; N],
        name_of: fn(T) -> &'static str,
    ) {
        for value in all {
            let read = from_stored_name(all, name_of, name_of(value), 0, "value").unwrap();
            assert_eq!(read, value, "{} reads back as {read:?}", name_of(value));
        }
    }

    #[test]
    fn every_stored_name_reads_back_as_its_value() {
        reads_back(Provider::ALL, Provider::as_str);
        reads_back(Permission::ALL, Permission::as_str);
        reads_back(ApprovalDecision::ALL, ApprovalDecision::as_str);
        reads_back(Ownership::ALL, Ownership::as_str);
        reads_back(Effort::ALL, Effort::as_str);
    }
}
