// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

//!
//! Generates tests for a given endpoint, with the expected status:
//! - positive: the request that should work, with its params taken from a row of the endpoint's table
//! (only for auto-generated endpoints, otherwise placeholders are used).
//! - 401: without a session, if the endpoint requires authentication.
//! - 404: a row that doesn't exist, if the endpoint returns an unique row (`get_one`).
//! NOTE: generated tests that modify data (e.g. POST, PUT, DELETE) will modify the sample row.
//!

use crate::*;

use databases::*;

use sea_orm::{FromQueryResult, QueryResult};

/// Primary key used to request rows that don't exist.
const MISSING_ID: &str = "999999999";

/// Generates the tests for the endpoint with the given id.
pub async fn generate_tests(endpoint_id: &str) -> Result<CheapVec<EndpointTest>> {
    let Some(endpoint) = RuntimeCx::acquire()
        .build()
        .read()
        .await
        .endpoints()
        .inner()
        .iter()
        .find(|endpoint| endpoint.id() == endpoint_id)
        .cloned()
    else {
        bail!("Cannot find endpoint with id `{}`.", endpoint_id);
    };

    let ExecutionTarget::Http(http_target) = endpoint.execution_target() else {
        bail!("Tests can only be generated for HTTP endpoints.");
    };

    // The table of auto-generated endpoints is set in their metadata.
    let table = match endpoint.metadata() {
        Some(MetadataKind::Map(metadata)) => metadata.get("table").cloned(),
        _ => None,
    };

    let (sample_row, pk) = match &table {
        Some(table) => sample_row(table).await?,
        None => (None, None),
    };

    let route_params = regex::Regex::new(r"\{(\w+)\}")
        .unwrap()
        .captures_iter(http_target.route())
        .map(|captures| captures[1].to_compact_string())
        .collect::<CheapVec<CompactString>>();

    // Gets the value of a column from the sample row.
    let column = |name: &str| -> Option<serde_json::Value> {
        let name = match (name, &pk) {
            ("id", Some(pk)) => pk.as_str(),
            _ => name,
        };

        sample_row
            .as_ref()
            .and_then(|row| row.get(name))
            .filter(|value| !value.is_null())
            .cloned()
    };

    let as_param = |value: serde_json::Value| -> serde_json::Value {
        match value {
            serde_json::Value::String(_) => value,
            _ => value.to_string().into(),
        }
    };

    let route_values = route_params
        .iter()
        .map(|param| {
            (
                param.to_string(),
                column(param).map(as_param).unwrap_or("1".into()),
            )
        })
        .collect::<serde_json::Map<_, _>>();

    let query_values = http_target
        .query_params()
        .iter()
        .map(|param| {
            (
                param.to_string(),
                column(param).map(as_param).unwrap_or("".into()),
            )
        })
        .collect::<serde_json::Map<_, _>>();

    let body = http_target
        .body_params()
        .iter()
        .map(|param| (param.to_string(), column(param).unwrap_or("".into())))
        .collect::<serde_json::Map<_, _>>();

    let test = |name: &str,
                description: String,
                route_values: serde_json::Map<String, serde_json::Value>,
                expected_status: Option<u16>,
                anonymous: bool|
     -> EndpointTest {
        let mut metadata = HashMap::<CompactString, serde_json::Value>::from_iter([
            ("route_params".into(), route_values.into()),
            ("query_params".into(), query_values.to_owned().into()),
            ("body".into(), body.to_owned().into()),
        ]);

        if let Some(expected_status) = expected_status {
            metadata.insert(
                "response".into(),
                json!({ "route": "", "status": expected_status, "time": "", "body": "" }),
            );
        }

        if anonymous {
            metadata.insert("anonymous".into(), true.into());
        }

        EndpointTest::new(
            format!("{} · {}", endpoint.id(), name).into(),
            endpoint.id().to_owned(),
            Some(description.into()),
            Some(metadata),
        )
    };

    let mut tests = CheapVec::new();

    // The positive test of an auto-generated endpoint that targets a row requires its table not to be empty.
    if table.is_none() || sample_row.is_some() || route_params.is_empty() {
        tests.push(test(
            "ok",
            format!(
                "Request to `{}` that should succeed{}.",
                endpoint.id(),
                match http_target.method() {
                    HttpMethod::Get => "",
                    _ => " (WARNING: it modifies the database)",
                }
            ),
            route_values.to_owned(),
            None,
            false,
        ));
    }

    if let AuthLevel::Required = endpoint.auth().level() {
        tests.push(test(
            "401 without session",
            format!("Request to `{}` without a session.", endpoint.id()),
            route_values.to_owned(),
            Some(401),
            true,
        ));
    }

    if endpoint.tags().iter().any(|tag| tag == "get_one") && !route_params.is_empty() {
        tests.push(test(
            "404 missing row",
            format!(
                "Request to `{}` for a row that doesn't exist.",
                endpoint.id()
            ),
            route_params
                .iter()
                .map(|param| (param.to_string(), MISSING_ID.into()))
                .collect(),
            Some(404),
            false,
        ));
    }

    Ok(tests)
}

/// Returns a row of the given table and its primary key's column.
async fn sample_row(
    table: &str,
) -> Result<(
    Option<serde_json::Map<String, serde_json::Value>>,
    Option<CompactString>,
)> {
    let row = query_json(
        format!("SELECT * FROM `{}` LIMIT 1", table.replace('`', "``")).into(),
        CheapVec::new(),
    )
    .await?
    .into_iter()
    .next()
    .and_then(|row| row.as_object().cloned());

    let pk = query_json(
        "SELECT COLUMN_NAME AS name FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? AND COLUMN_KEY = 'PRI' LIMIT 1".into(),
        CheapVec::from_iter([table.into()]),
    )
    .await?
    .into_iter()
    .next()
    .and_then(|row| row.get("name").and_then(|name| name.as_str()).map(|name| name.into()));

    Ok((row, pk))
}

/// Executes a query on the main database and returns its rows as JSON objects.
/// NOTE: `values` are bound to the query's `?` placeholders in order.
/// TODO: replace with a public helper from `waveless_sql` (see waveless' TODO.md).
async fn query_json(
    query: CompactString,
    values: CheapVec<CompactString, 8>,
) -> Result<CheapVec<serde_json::Value>> {
    let db_conn = databases::DatabasesManager::acquire().search(&"main".into())?;

    let DatabaseOutput::Any(res) = db_conn
        .execute(match values.is_empty() {
            true => DatabaseInput::Query(query),
            false => DatabaseInput::QueryValues(query, values),
        })
        .await?
    else {
        bail!("Unexpected database's output.");
    };

    let Ok(rows) = res.downcast::<Vec<QueryResult>>() else {
        bail!("Cannot downcast to SQL query result.");
    };

    rows.iter()
        .map(|row| {
            sea_orm::JsonValue::from_query_result(row, "")
                .wrap_err("Cannot serialize row into JSON.")
        })
        .collect()
}
