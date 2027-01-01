// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

use crate::*;

use databases::*;
use http_executor::*;

use waveless_sql::databases::mysql::*;

use sea_schema::mysql::{def::ColumnKey, discovery::SchemaDiscovery};

/// Returns the main database's schema: tables, columns and foreign keys.
#[derive(Clone, Serialize, Deserialize, BoxedAny, Getters, Display, Debug)]
#[display("Schema.")]
pub struct Schema;

impl AnyExt for Schema {
    fn name(&self) -> &str {
        "silence_schema"
    }
}

/// Discovers the main database's schema (borrowed from `waveless_sql::generator::mysql`).
#[typetag::serde(name = "Schema")]
#[async_trait]
impl AnyHttpExecutor for Schema {
    async fn execute(&self, cx: PipelineCx, _db_conns: DbConns) -> PipelineResult {
        let PipelineCx { request, response } = cx;

        let mut response = response.unwrap_or_default();

        *response.body_mut() = None; // Empty the response body set by previous execution steps.

        let Ok(mysql_conn) = databases::DatabasesManager::acquire()
            .search(&"main".into())?
            .into_arc_any()
            .downcast::<MySQLConnection>()
        else {
            Err(RequestError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The main database is not a MySQL database.".into(),
            ))?
        };

        let conn_pool = mysql_conn.get().get_mysql_connection_pool();

        let schema = SchemaDiscovery::new(
            (*conn_pool).to_owned(),
            conn_pool
                .connect_options()
                .get_database()
                .unwrap_or_default(),
        )
        .discover()
        .await
        .wrap_err("Cannot discover the database's schema.")?;

        let tables = schema
            .tables
            .iter()
            .map(|table| {
                (
                    table.info.name.to_owned(),
                    json!({
                        "columns": table.columns.iter().map(|column| json!({
                            "name": column.name,
                            // The column type's variant name (e.g. `Int(...)` -> `int`).
                            "type": format!("{:?}", column.col_type)
                                .split(['(', ' ', '{'])
                                .next()
                                .unwrap_or_default()
                                .to_lowercase(),
                            "nullable": column.null,
                            "primary_key": column.key == ColumnKey::Primary,
                        })).collect::<CheapVec<_>>(),
                        "foreign_keys": table.foreign_keys.iter().map(|foreign_key| json!({
                            "columns": foreign_key.columns,
                            "referenced_table": foreign_key.referenced_table,
                            "referenced_columns": foreign_key.referenced_columns,
                        })).collect::<CheapVec<_>>(),
                    }),
                )
            })
            .collect::<serde_json::Map<_, _>>();

        *response.body_mut() = Some(BodyValue::Json(serde_json::Value::Object(tables)));

        Ok((
            PipelineCx {
                request,
                response: Some(response),
            },
            PipelineAction::Continue(None),
        ))
    }
}
