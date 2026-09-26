use super::*;



#[test]

fn json_roundtrip_preserves_conn_str() {

    let pg = ExternalSourceKind::Postgres {

        conn_str: "postgres://user:pass@host:5432/db".into(),

        schema: "public".into(),

        table: "orders".into(),

    };

    let s = serialize_kind(&pg);

    assert!(s.starts_with('{'), "should be JSON: {}", s);

    let back = parse_external_source_kind(&s);

    match back {

        ExternalSourceKind::Postgres {

            conn_str,

            schema,

            table,

        } => {

            assert_eq!(conn_str, "postgres://user:pass@host:5432/db");

            assert_eq!(schema, "public");

            assert_eq!(table, "orders");

        }

        _ => panic!("wrong variant"),

    }

}



#[test]

fn legacy_description_still_parses() {

    let kind = parse_external_source_kind("PostgreSQL:public.orders");

    match kind {

        ExternalSourceKind::Postgres { schema, table, .. } => {

            assert_eq!(schema, "public");

            assert_eq!(table, "orders");

        }

        _ => panic!("wrong variant"),

    }

}



#[test]

fn csv_json_roundtrip() {

    let csv = ExternalSourceKind::Csv {

        path: "/data/x.csv".into(),

    };

    let s = serialize_kind(&csv);

    let back = parse_external_source_kind(&s);

    match back {

        ExternalSourceKind::Csv { path } => assert_eq!(path, "/data/x.csv"),

        _ => panic!("wrong variant"),

    }

}

