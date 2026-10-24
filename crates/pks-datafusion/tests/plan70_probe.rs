//! plan70 前哨探针 B:绕 PksSqlRouter,直接 DF SessionContext 验三案
//! (bool cast 全谱 / 数组渲染 / timestamptz 渲染)。临时诊断件。
use datafusion::prelude::SessionContext;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn df_layer_probes() {
    let ctx = SessionContext::new();
    // ① bool cast 全谱:PG 认 t/f/True/TRUE/1/0/yes/on;DF 只认什么?
    for lit in ["'t'", "'f'", "'True'", "'TRUE'", "'true'", "'1'", "'0'", "'yes'"] {
        let sql = format!("SELECT cast({lit} as boolean)");
        match ctx.sql(&sql).await {
            Ok(d) => match d.collect().await {
                Ok(b) => println!("bool {lit} => {b:?}"),
                Err(e) => println!("bool {lit} => ERR {e}"),
            },
            Err(e) => println!("bool {lit} => ERR {e}"),
        }
    }
    // ② 数组渲染:DF any_value/数组字面量输出形态
    for sql in [
        "SELECT any_value(v) FROM (VALUES (ARRAY['hello','world'])) AS v (v)",
        "SELECT make_array('hello','world')",
    ] {
        match ctx.sql(sql).await {
            Ok(d) => match d.collect().await {
                Ok(b) => println!("{sql}\n    => {b:?}"),
                Err(e) => println!("{sql} => ERR {e}"),
            },
            Err(e) => println!("{sql} => ERR {e}"),
        }
    }
    // ③ timestamptz 渲染
    for sql in [
        "SELECT cast('20011227 040506+08' as timestamp with time zone)",
        "SELECT cast('2001-12-27 04:05:06+08' as timestamptz)",
    ] {
        match ctx.sql(sql).await {
            Ok(d) => match d.collect().await {
                Ok(b) => println!("{sql}\n    => {b:?}"),
                Err(e) => println!("{sql} => ERR {e}"),
            },
            Err(e) => println!("{sql} => ERR {e}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn insert_chain_probe() {
    let ctx = SessionContext::new();
    ctx.sql("CREATE TABLE bt (f1 boolean)")
        .await
        .unwrap()
        .collect()
        .await
        .unwrap();
    for lit in ["bool 't'", "bool 'True'", "bool 'true'", "'t'::boolean"] {
        let sql = format!("INSERT INTO bt VALUES ({lit})");
        match ctx.sql(&sql).await {
            Ok(d) => {
                if let Err(e) = d.collect().await {
                    println!("INSERT {lit} => ERR {e}");
                }
            }
            Err(e) => println!("INSERT {lit} => PLAN-ERR {e}"),
        }
    }
    let d = ctx.sql("SELECT f1 FROM bt").await.unwrap().collect().await.unwrap();
    println!("SELECT f1 => {d:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stddev_nan_probe() {
    let ctx = SessionContext::new();
    for sql in [
        "SELECT stddev_pop('nan'::float8), stddev_samp('nan'::float8)",
        "SELECT variance('nan'::float8)",
    ] {
        match ctx.sql(sql).await {
            Ok(d) => match d.collect().await {
                Ok(b) => println!("{sql}\n    => {b:?}"),
                Err(e) => println!("{sql} => ERR {e}"),
            },
            Err(e) => println!("{sql} => PLAN-ERR {e}"),
        }
    }
}

#[test]
fn tz_render_probe() {
    // PST8PDT 会话时区下 timestamptz 渲染(等价 runner 的 asctime 路径)
    // 时区经外部 env 注入(edition 2024 set_var unsafe)
    let sess = pks_common::entity::extended_types::session_timezone();
    println!("session tz = {sess:?}");
    // 2001-12-27 04:05:06+08 → UTC 2001-12-26 20:05:06 → PST 应 12:05:06
    let utc_us = 1009392306_000_000i64; // 2001-12-26T20:05:06Z epoch us
    match pks_common::entity::extended_types::format_timestamptz_asctime(utc_us, &sess) {
        Some(s) => println!("render = {s}"),
        None => println!("render = None"),
    }
}
