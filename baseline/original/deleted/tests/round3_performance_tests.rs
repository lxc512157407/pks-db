// 绗?杞€ц兘鍜屽苟鍙戞祴璇?- 缁煎悎鎬ц兘娴嬭瘯濂椾欢
//
// 娴嬭瘯瑕嗙洊鑼冨洿锛?// - 鍚炲悙閲忔祴璇曪紙TPS銆両OPS绛夛級
// - 寤惰繜娴嬭瘯锛堝钩鍧囥€丳95銆丳99绛夛級
// - 骞跺彂鍘嬪姏娴嬭瘯
// - 璧勬簮鍒╃敤鐜囨祴璇?// - 闀挎椂闂寸ǔ瀹氭€ф祴璇?// - 鎬ц兘鍥炲綊娴嬭瘯

use pks_db::storage::bitcask::engine::PksEngine;
use pks_db::crypto::sm3::{Sm3Hash, hmac_sm3};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::entity::EntityDef;
use tempfile::TempDir;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(test)]
mod performance_round3_tests {
    use super::*;

    // ==================== Bitcask 瀛樺偍寮曟搸鎬ц兘娴嬭瘯 ====================

    /// 娴嬭瘯3.1锛氬崟绾跨▼鎻掑叆鍚炲悙閲?- 楠岃瘉鍩烘湰鍐欏叆鎬ц兘
    #[test]
    fn test_single_thread_insert_throughput() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "throughput_ns";
        let num_operations = 10000;
        let value_size = 1024; // 1KB
        
        let start = Instant::now();
        
        for i in 0..num_operations {
            let key = format!("key_{}", i);
            let value = vec![0x42u8; value_size];
            engine.insert(namespace, key.as_bytes(), &value).unwrap();
        }
        
        let duration = start.elapsed();
        let throughput = num_operations as f64 / duration.as_secs_f64();
        
        println!("鍗曠嚎绋嬫彃鍏ュ悶鍚愰噺: {:.2} ops/s", throughput);
        println!("骞冲潎寤惰繜: {:.2} ms", duration.as_millis() as f64 / num_operations as f64);
        
        // 鎬ц兘瑕佹眰锛氳嚦灏?000 ops/s
        assert!(throughput >= 1000.0, "鍗曠嚎绋嬫彃鍏ュ悶鍚愰噺搴旇 >= 1000 ops/s锛屽疄闄? {:.2}", throughput);
    }

    /// 娴嬭瘯3.2锛氬绾跨▼骞跺彂鎻掑叆鍚炲悙閲?- 楠岃瘉骞跺彂鍐欏叆鎬ц兘
    #[test]
    fn test_multi_thread_insert_throughput() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "concurrent_throughput_ns".to_string();
        let num_threads = 10;
        let operations_per_thread = 1000;
        let value_size = 1024;
        
        let start = Instant::now();
        let mut handles = vec![];
        
        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();
            
            let handle = std::thread::spawn(move || {
                for i in 0..operations_per_thread {
                    let key = format!("thread_{}_key_{}", thread_id, i);
                    let value = vec![0x42u8; value_size];
                    let _ = engine_clone.insert(&ns_clone, key.as_bytes(), &value);
                }
            });
            
            handles.push(handle);
        }
        
        for handle in handles {
            handle.join().unwrap();
        }
        
        let duration = start.elapsed();
        let total_operations = num_threads * operations_per_thread;
        let throughput = total_operations as f64 / duration.as_secs_f64();
        
        println!("澶氱嚎绋嬫彃鍏ュ悶鍚愰噺: {:.2} ops/s ({}绾跨▼)", throughput, num_threads);
        println!("骞冲潎寤惰繜: {:.2} ms", duration.as_millis() as f64 / total_operations as f64);
        
        // 鎬ц兘瑕佹眰锛氬苟鍙戝悶鍚愰噺搴旇鏄捐憲楂樹簬鍗曠嚎绋?        assert!(throughput >= 2000.0, "澶氱嚎绋嬫彃鍏ュ悶鍚愰噺搴旇 >= 2000 ops/s锛屽疄闄? {:.2}", throughput);
    }

    /// 娴嬭瘯3.3锛氳鍙栨€ц兘娴嬭瘯 - 楠岃瘉璇诲彇鍚炲悙閲?    #[test]
    fn test_read_throughput() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "read_throughput_ns";
        let num_records = 10000;
        
        // 棰勫厛鎻掑叆鏁版嵁
        for i in 0..num_records {
            let key = format!("key_{}", i);
            let value = format!("value_{}", i);
            engine.insert(namespace, key.as_bytes(), value.as_bytes()).unwrap();
        }
        
        // 娴嬭瘯璇诲彇鎬ц兘
        let start = Instant::now();
        
        for i in 0..num_records {
            let key = format!("key_{}", i);
            let _ = engine.get(namespace, key.as_bytes());
        }
        
        let duration = start.elapsed();
        let throughput = num_records as f64 / duration.as_secs_f64();
        
        println!("璇诲彇鍚炲悙閲? {:.2} ops/s", throughput);
        println!("骞冲潎寤惰繜: {:.2} ms", duration.as_millis() as f64 / num_records as f64);
        
        // 璇诲彇鎬ц兘搴旇寰堥珮
        assert!(throughput >= 5000.0, "璇诲彇鍚炲悙閲忓簲璇?>= 5000 ops/s锛屽疄闄? {:.2}", throughput);
    }

    /// 娴嬭瘯3.4锛氭贩鍚堣鍐欐€ц兘 - 楠岃瘉娣峰悎宸ヤ綔璐熻浇鎬ц兘
    #[test]
    fn test_mixed_read_write_performance() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "mixed_workload_ns".to_string();
        
        // 棰勫厛鎻掑叆涓€浜涙暟鎹?        for i in 0..1000 {
            let key = format!("existing_key_{}", i);
            let value = format!("existing_value_{}", i);
            engine.insert(&namespace, key.as_bytes(), value.as_bytes()).unwrap();
        }
        
        let num_threads = 8;
        let operations_per_thread = 500;
        let start = Instant::now();
        let mut handles = vec![];
        
        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();
            
            let handle = std::thread::spawn(move || {
                for i in 0..operations_per_thread {
                    if i % 3 == 0 {
                        // 鍐欐搷浣?                        let key = format!("new_thread_{}_key_{}", thread_id, i);
                        let value = format!("new_thread_{}_value_{}", thread_id, i);
                        let _ = engine_clone.insert(&ns_clone, key.as_bytes(), value.as_bytes());
                    } else {
                        // 璇绘搷浣?                        let key = format!("existing_key_{}", i % 1000);
                        let _ = engine_clone.get(&ns_clone, key.as_bytes());
                    }
                }
            });
            
            handles.push(handle);
        }
        
        for handle in handles {
            handle.join().unwrap();
        }
        
        let duration = start.elapsed();
        let total_operations = num_threads * operations_per_thread;
        let throughput = total_operations as f64 / duration.as_secs_f64();
        
        println!("娣峰悎璇诲啓鍚炲悙閲? {:.2} ops/s", throughput);
        
        assert!(throughput >= 1500.0, "娣峰悎璇诲啓鍚炲悙閲忓簲璇?>= 1500 ops/s锛屽疄闄? {:.2}", throughput);
    }

    /// 娴嬭瘯3.5锛氭壒閲忔搷浣滄€ц兘 - 楠岃瘉鎵归噺鍐欏叆鎬ц兘
    #[test]
    fn test_batch_operation_performance() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "batch_perf_ns";
        let batch_sizes = vec![1, 10, 100, 1000];
        let total_operations = 10000;
        
        for batch_size in batch_sizes {
            let num_batches = total_operations / batch_size;
            
            let start = Instant::now();
            
            for batch_num in 0..num_batches {
                let mut batch = Vec::new();
                for i in 0..batch_size {
                    let key = format!("batch_{}_key_{}", batch_size, batch_num * batch_size + i);
                    let value = format!("batch_{}_value_{}", batch_size, batch_num * batch_size + i);
                    batch.push((key.into_bytes(), value.into_bytes()));
                }
                
                let _ = engine.insert_many(namespace, &batch);
            }
            
            let duration = start.elapsed();
            let throughput = total_operations as f64 / duration.as_secs_f64();
            
            println!("鎵归噺澶у皬 {}: 鍚炲悙閲?{:.2} ops/s, 骞冲潎寤惰繜 {:.2} ms",
                     batch_size, throughput,
                     duration.as_millis() as f64 / total_operations as f64);
        }
    }

    /// 娴嬭瘯3.6锛氬欢杩熷垎甯冩祴璇?- 楠岃瘉鎿嶄綔寤惰繜鐨勭粺璁＄壒鎬?    #[test]
    fn test_latency_distribution() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "latency_ns";
        let num_operations = 1000;
        let mut latencies = Vec::new();
        
        for i in 0..num_operations {
            let key = format!("key_{}", i);
            let value = vec![0x42u8; 1024];
            
            let start = Instant::now();
            engine.insert(namespace, key.as_bytes(), &value).unwrap();
            let latency = start.elapsed();
            
            latencies.push(latency.as_micros() as f64);
        }
        
        // 璁＄畻缁熻鎸囨爣
        latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());
        
        let avg_latency = latencies.iter().sum::<f64>() / latencies.len() as f64;
        let p50_latency = latencies[num_operations / 2];
        let p95_latency = latencies[(num_operations * 95) / 100];
        let p99_latency = latencies[(num_operations * 99) / 100];
        
        println!("寤惰繜缁熻:");
        println!("  骞冲潎: {:.2} 渭s", avg_latency);
        println!("  P50: {:.2} 渭s", p50_latency);
        println!("  P95: {:.2} 渭s", p95_latency);
        println!("  P99: {:.2} 渭s", p99_latency);
        
        // 鎬ц兘瑕佹眰锛歅99寤惰繜涓嶅簲璇ヨ繃楂?        assert!(p99_latency < 10000.0, "P99寤惰繜搴旇 < 10ms锛屽疄闄? {:.2} 渭s", p99_latency);
    }

    // ==================== SM3 鍔犲瘑鎬ц兘娴嬭瘯 ====================

    /// 娴嬭瘯3.7锛歋M3鍝堝笇鎬ц兘 - 楠岃瘉鍝堝笇璁＄畻閫熷害
    #[test]
    fn test_sm3_hash_performance() {
        let data_sizes = vec![1024, 10240, 102400, 1024000]; // 1KB, 10KB, 100KB, 1MB
        let iterations = 100;
        
        for size in data_sizes {
            let data = vec![0x42u8; size];
            
            let start = Instant::now();
            
            for _ in 0..iterations {
                let _ = Sm3Hash::hash(&data);
            }
            
            let duration = start.elapsed();
            let throughput = (iterations as f64 * size as f64) / (1024.0 * 1024.0 * duration.as_secs_f64());
            
            println!("SM3鍝堝笇鎬ц兘 (鏁版嵁澶у皬: {}KB): 鍚炲悙閲?{:.2} MB/s",
                     size / 1024, throughput);
            
            assert!(throughput >= 10.0, "SM3鍝堝笇鍚炲悙閲忓簲璇?>= 10 MB/s锛屽疄闄? {:.2}", throughput);
        }
    }

    /// 娴嬭瘯3.8锛欻MAC-SM3鎬ц兘 - 楠岃瘉HMAC璁＄畻閫熷害
    #[test]
    fn test_hmac_sm3_performance() {
        let data_sizes = vec![1024, 10240, 102400]; // 1KB, 10KB, 100KB
        let key_sizes = vec![16, 32, 64];
        let iterations = 100;
        
        for data_size in data_sizes {
            for key_size in key_sizes {
                let data = vec![0x42u8; data_size];
                let key = vec![0x43u8; key_size];
                
                let start = Instant::now();
                
                for _ in 0..iterations {
                    let _ = hmac_sm3(&key, &data);
                }
                
                let duration = start.elapsed();
                let throughput = (iterations as f64 * data_size as f64) / (1024.0 * 1024.0 * duration.as_secs_f64());
                
                println!("HMAC-SM3鎬ц兘 (鏁版嵁: {}KB, 瀵嗛挜: {}B): 鍚炲悙閲?{:.2} MB/s",
                         data_size / 1024, key_size, throughput);
                
                assert!(throughput >= 5.0, "HMAC鍚炲悙閲忓簲璇?>= 5 MB/s锛屽疄闄? {:.2}", throughput);
            }
        }
    }

    /// 娴嬭瘯3.9锛氭壒閲忓搱甯屾€ц兘 - 楠岃瘉鎵归噺澶勭悊鏁堢巼
    #[test]
    fn test_batch_hash_performance() {
        let batch_sizes = vec![10, 100, 1000, 10000];
        let message_size = 1024; // 1KB姣忔潯娑堟伅
        
        for batch_size in batch_sizes {
            let messages: Vec<&[u8]> = (0..batch_size)
                .map(|_| {
                    let msg = vec![0x42u8; message_size];
                    Box::leak(Box::new(msg)) as &[u8]
                })
                .collect();
            
            let start = Instant::now();
            let _ = Sm3Hash::batch_hash(&messages);
            let duration = start.elapsed();
            
            let throughput = (batch_size as f64 * message_size as f64) / (1024.0 * 1024.0 * duration.as_secs_f64());
            
            println!("鎵归噺鍝堝笇鎬ц兘 (鎵归噺澶у皬: {}): 鍚炲悙閲?{:.2} MB/s",
                     batch_size, throughput);
        }
    }

    // ==================== 鎵ц寮曟搸鎬ц兘娴嬭瘯 ====================

    /// 娴嬭瘯3.10锛氭墽琛屽紩鎿庢彃鍏ユ€ц兘 - 楠岃瘉楂樼骇鍒獳PI鎬ц兘
    #[test]
    fn test_executor_insert_performance() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let executor = DsqpExecutor::new(engine);
        
        // 鍒涘缓娴嬭瘯琛?        let table_def = EntityDef {
            name: "performance_test".to_string(),
            fields: vec![
                ("name".to_string(), "string".to_string()),
                ("value".to_string(), "number".to_string()),
            ],
            primary_key: "id".to_string(),
            indexes: vec![],
        };
        
        let create_req = DsqpRequest {
            operation: "create".to_string(),
            table: "performance_test".to_string(),
            data: serde_json::to_value(table_def).unwrap(),
            ..Default::default()
        };
        
        executor.execute(&create_req).unwrap();
        
        // 鎬ц兘娴嬭瘯
        let num_operations = 1000;
        let start = Instant::now();
        
        for i in 0..num_operations {
            let insert_req = DsqpRequest {
                operation: "insert".to_string(),
                table: "performance_test".to_string(),
                data_array: vec![serde_json::json!({
                    "name": format!("item_{}", i),
                    "value": i
                })],
                ..Default::default()
            };
            
            let _ = executor.execute(&insert_req);
        }
        
        let duration = start.elapsed();
        let throughput = num_operations as f64 / duration.as_secs_f64();
        
        println!("鎵ц寮曟搸鎻掑叆鍚炲悙閲? {:.2} ops/s", throughput);
        assert!(throughput >= 100.0, "鎵ц寮曟搸鍚炲悙閲忓簲璇?>= 100 ops/s锛屽疄闄? {:.2}", throughput);
    }

    /// 娴嬭瘯3.11锛氶暱鏃堕棿绋冲畾鎬ф祴璇?- 楠岃瘉闀挎椂闂磋繍琛岀ǔ瀹氭€?    #[test]
    fn test_long_running_stability() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "stability_ns";
        let test_duration = Duration::from_secs(10); // 10绉掓祴璇?        let start_time = Instant::now();
        let mut operation_count = 0;
        
        while start_time.elapsed() < test_duration {
            let key = format!("key_{}", operation_count);
            let value = format!("value_{}", operation_count);
            
            let _ = engine.insert(namespace, key.as_bytes(), value.as_bytes());
            operation_count += 1;
        }
        
        let duration = start_time.elapsed();
        let throughput = operation_count as f64 / duration.as_secs_f64();
        
        println!("闀挎椂闂寸ǔ瀹氭€ф祴璇? {}绉掑唴瀹屾垚{}娆℃搷浣滐紝鍚炲悙閲?{:.2} ops/s",
                 duration.as_secs(), operation_count, throughput);
        
        // 楠岃瘉鏁版嵁瀹屾暣鎬?        for i in 0..operation_count.min(100) {
            let key = format!("key_{}", i);
            let retrieved = engine.get(namespace, key.as_bytes()).unwrap();
            assert!(retrieved.is_some(), "闀挎椂闂磋繍琛屽悗鏁版嵁搴旇浠嶇劧瀹屾暣");
        }
        
        assert!(throughput >= 500.0, "闀挎椂闂磋繍琛屽悶鍚愰噺搴旇淇濇寔绋冲畾");
    }

    /// 娴嬭瘯3.12锛氬唴瀛樻硠婕忔祴璇?- 楠岃瘉鍐呭瓨浣跨敤绋冲畾鎬?    #[test]
    fn test_memory_leak_detection() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "memory_ns";
        let iterations = 10000;
        
        // 璁板綍鍒濆鍐呭瓨浣跨敤锛堣繎浼硷級
        let _initial_operations = iterations;
        
        for i in 0..iterations {
            let key = format!("key_{}", i);
            let value = vec![0x42u8; 1024];
            
            let _ = engine.insert(namespace, key.as_bytes(), &value);
            
            // 瀹氭湡娓呯悊鏃ф暟鎹?            if i > 0 && i % 1000 == 0 {
                let cleanup_key = format!("key_{}", i - 1000);
                let _ = engine.get(namespace, cleanup_key.as_bytes());
            }
        }
        
        // 濡傛灉鏈夊唴瀛樻硠婕忥紝鍚庣画鎿嶄綔浼氬彉鎱?        let start = Instant::now();
        for i in iterations..iterations + 1000 {
            let key = format!("late_key_{}", i);
            let value = vec![0x43u8; 1024];
            let _ = engine.insert(namespace, key.as_bytes(), &value);
        }
        let late_duration = start.elapsed();
        
        println!("鍐呭瓨娉勬紡娴嬭瘯: 鍚庢湡1000娆℃搷浣滆€楁椂 {:?}", late_duration);
        
        // 鍚庢湡鎿嶄綔涓嶅簲璇ユ樉钁楀彉鎱?        assert!(late_duration < Duration::from_secs(5), "鍚庢湡鎿嶄綔鎬ц兘涓嶅簲璇ユ樉钁椾笅闄?);
    }

    /// 娴嬭瘯3.13锛氬苟鍙戝帇鍔涙瀬闄愭祴璇?- 楠岃瘉绯荤粺鏋侀檺鎬ц兘
    #[test]
    fn test_concurrent_stress_limit() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "stress_ns".to_string();
        
        // 娴嬭瘯涓嶅悓鐨勫苟鍙戠骇鍒?        let concurrent_levels = vec![1, 2, 4, 8, 16, 32];
        let operations_per_thread = 100;
        
        for concurrent_level in concurrent_levels {
            let start = Instant::now();
            let mut handles = vec![];
            
            for thread_id in 0..concurrent_level {
                let engine_clone = Arc::clone(&engine);
                let ns_clone = namespace.clone();
                
                let handle = std::thread::spawn(move || {
                    for i in 0..operations_per_thread {
                        let key = format!("level_{}_thread_{}_key_{}", concurrent_level, thread_id, i);
                        let value = vec![0x42u8; 512];
                        let _ = engine_clone.insert(&ns_clone, key.as_bytes(), &value);
                    }
                });
                
                handles.push(handle);
            }
            
            for handle in handles {
                handle.join().unwrap();
            }
            
            let duration = start.elapsed();
            let total_operations = concurrent_level * operations_per_thread;
            let throughput = total_operations as f64 / duration.as_secs_f64();
            
            println!("骞跺彂绾у埆 {}: 鍚炲悙閲?{:.2} ops/s, 骞冲潎寤惰繜 {:.2} ms",
                     concurrent_level, throughput,
                     duration.as_millis() as f64 / total_operations as f64);
        }
    }

    /// 娴嬭瘯3.14锛氳祫婧愮珵浜夋祴璇?- 楠岃瘉璧勬簮绔炰簤涓嬬殑鎬ц兘
    #[test]
    fn test_resource_contention() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "contention_ns".to_string();
        let num_threads = 10;
        let operations_per_thread = 1000;
        
        let start = Instant::now();
        let mut handles = vec![];
        
        // 鎵€鏈夌嚎绋嬬珵浜夊悓涓€涓猭ey
        let competitive_key = "competitive_key".to_string();
        
        for thread_id in 0..num_threads {
            let engine_clone = Arc::clone(&engine);
            let ns_clone = namespace.clone();
            let key_clone = competitive_key.clone();
            
            let handle = std::thread::spawn(move || {
                for i in 0..operations_per_thread {
                    let value = format!("thread_{}_value_{}", thread_id, i);
                    let _ = engine_clone.insert(&ns_clone, key_clone.as_bytes(), value.as_bytes());
                    let _ = engine_clone.get(&ns_clone, key_clone.as_bytes());
                }
            });
            
            handles.push(handle);
        }
        
        for handle in handles {
            handle.join().unwrap();
        }
        
        let duration = start.elapsed();
        let total_operations = num_threads * operations_per_thread * 2; // 姣忔寰幆鍖呭惈鍐欏叆鍜岃鍙?        let throughput = total_operations as f64 / duration.as_secs_f64();
        
        println!("璧勬簮绔炰簤娴嬭瘯: 鍚炲悙閲?{:.2} ops/s", throughput);
        
        // 鍗充娇鍦ㄩ珮绔炰簤鎯呭喌涓嬶紝绯荤粺涔熷簲璇ヤ繚鎸佸熀鏈殑鎬ц兘
        assert!(throughput >= 100.0, "楂樼珵浜夋儏鍐典笅鍚炲悙閲忓簲璇?>= 100 ops/s");
    }

    /// 娴嬭瘯3.15锛氭€ц兘鍥炲綊娴嬭瘯 - 寤虹珛鎬ц兘鍩哄噯
    #[test]
    fn test_performance_regression_baseline() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "baseline_ns";
        let baseline_operations = 5000;
        
        // 寤虹珛鍩哄噯鎬ц兘
        let start = Instant::now();
        
        for i in 0..baseline_operations {
            let key = format!("baseline_key_{}", i);
            let value = vec![0x42u8; 256];
            engine.insert(namespace, key.as_bytes(), &value).unwrap();
        }
        
        let baseline_duration = start.elapsed();
        let baseline_throughput = baseline_operations as f64 / baseline_duration.as_secs_f64();
        
        println!("鎬ц兘鍩哄噯: 鍚炲悙閲?{:.2} ops/s", baseline_throughput);
        
        // 楠岃瘉鍩哄噯鎬ц兘鏄惁鍚堢悊
        assert!(baseline_throughput >= 1000.0, "鍩哄噯鍚炲悙閲忓簲璇?>= 1000 ops/s");
        
        // 鍦ㄥ疄闄呴」鐩腑锛岃繖閲屽簲璇ュ皢鍩哄噯鍊间繚瀛樺埌鏂囦欢涓?        // 鍚庣画娴嬭瘯鍙互姣旇緝褰撳墠鎬ц兘涓庡熀鍑嗗€肩殑宸紓
    }

    /// 娴嬭瘯3.16锛氫笉鍚屾暟鎹ぇ灏忔€ц兘褰卞搷 - 楠岃瘉鏁版嵁澶у皬瀵规€ц兘鐨勫奖鍝?    #[test]
    fn test_data_size_performance_impact() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let data_sizes = vec![64, 256, 1024, 4096, 16384]; // 涓嶅悓鏁版嵁澶у皬
        let operations_per_size = 1000;
        
        println!("鏁版嵁澶у皬鎬ц兘褰卞搷鍒嗘瀽:");
        
        for size in data_sizes {
            let namespace = format!("size_{}_ns", size);
            
            let start = Instant::now();
            
            for i in 0..operations_per_size {
                let key = format!("key_{}", i);
                let value = vec![0x42u8; size];
                engine.insert(&namespace, key.as_bytes(), &value).unwrap();
            }
            
            let duration = start.elapsed();
            let throughput = operations_per_size as f64 / duration.as_secs_f64();
            let avg_latency = duration.as_micros() as f64 / operations_per_size as f64;
            
            println!("  鏁版嵁澶у皬: {:5}B, 鍚炲悙閲? {:8.2} ops/s, 骞冲潎寤惰繜: {:8.2} 渭s",
                     size, throughput, avg_latency);
        }
    }

    /// 娴嬭瘯3.17锛氬喎鍚姩鎬ц兘 - 楠岃瘉绯荤粺鍚姩鎬ц兘
    #[test]
    fn test_cold_start_performance() {
        let temp_dir = TempDir::new().unwrap();
        
        // 娴嬭瘯鍐峰惎鍔ㄦ椂闂?        let start = Instant::now();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        let open_duration = start.elapsed();
        
        println!("寮曟搸鍐峰惎鍔ㄦ椂闂? {:?}", open_duration);
        assert!(open_duration < Duration::from_secs(1), "鍐峰惎鍔ㄦ椂闂村簲璇?< 1绉?);
        
        // 娴嬭瘯棣栨鎿嶄綔鎬ц兘
        let namespace = "cold_start_ns";
        let start = Instant::now();
        engine.insert(namespace, b"first_key", b"first_value").unwrap();
        let first_op_duration = start.elapsed();
        
        println!("棣栨鎿嶄綔寤惰繜: {:?}", first_op_duration);
        
        // 娴嬭瘯鍚庣画鎿嶄綔鎬ц兘
        let start = Instant::now();
        for i in 0..100 {
            let key = format!("key_{}", i);
            let value = format!("value_{}", i);
            engine.insert(namespace, key.as_bytes(), value.as_bytes()).unwrap();
        }
        let subsequent_duration = start.elapsed();
        
        let subsequent_throughput = 100.0 / subsequent_duration.as_secs_f64();
        println!("鍚庣画鎿嶄綔鍚炲悙閲? {:.2} ops/s", subsequent_throughput);
    }

    /// 娴嬭瘯3.18锛氱紦瀛樻晥鐜囨祴璇?- 楠岃瘉缂撳瓨鏁堟灉
    #[test]
    fn test_cache_efficiency() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "cache_ns";
        let num_records = 1000;
        
        // 鎻掑叆鏁版嵁
        for i in 0..num_records {
            let key = format!("key_{}", i);
            let value = format!("value_{}", i);
            engine.insert(namespace, key.as_bytes(), value.as_bytes()).unwrap();
        }
        
        // 娴嬭瘯缂撳瓨鍛戒腑锛堥噸澶嶈鍙栫浉鍚屾暟鎹級
        let cache_key = "cache_test_key";
        engine.insert(namespace, cache_key.as_bytes(), b"cache_test_value").unwrap();
        
        let start = Instant::now();
        for _ in 0..1000 {
            let _ = engine.get(namespace, cache_key.as_bytes());
        }
        let cached_duration = start.elapsed();
        
        // 娴嬭瘯缂撳瓨鏈懡涓紙璇诲彇涓嶅悓鏁版嵁锛?        let start = Instant::now();
        for i in 0..1000 {
            let key = format!("key_{}", i % num_records);
            let _ = engine.get(namespace, key.as_bytes());
        }
        let uncached_duration = start.elapsed();
        
        let cached_throughput = 1000.0 / cached_duration.as_secs_f64();
        let uncached_throughput = 1000.0 / uncached_duration.as_secs_f64();
        
        println!("缂撳瓨鍛戒腑鍚炲悙閲? {:.2} ops/s", cached_throughput);
        println!("缂撳瓨鏈懡涓悶鍚愰噺: {:.2} ops/s", uncached_throughput);
        println!("缂撳瓨鍔犻€熸瘮: {:.2}x", cached_throughput / uncached_throughput);
        
        // 缂撳瓨鍛戒腑搴旇鏄捐憲蹇簬鏈懡涓?        assert!(cached_throughput > uncached_throughput * 1.5,
                "缂撳瓨鍛戒腑搴旇鑷冲皯蹇?.5鍊?);
    }

    /// 娴嬭瘯3.19锛氱鐩業/O鎬ц兘 - 楠岃瘉鎸佷箙鍖栨€ц兘
    #[test]
    fn test_disk_io_performance() {
        let temp_dir = TempDir::new().unwrap();
        let engine = PksEngine::open(temp_dir.path()).unwrap();
        
        let namespace = "disk_io_ns";
        let write_size = 1024 * 1024; // 1MB鍐欏叆
        let num_writes = 100;
        
        let start = Instant::now();
        
        for i in 0..num_writes {
            let key = format!("large_key_{}", i);
            let value = vec![0x42u8; write_size];
            engine.insert(namespace, key.as_bytes(), &value).unwrap();
        }
        
        let write_duration = start.elapsed();
        let write_throughput = (num_writes as f64 * write_size as f64) / (1024.0 * 1024.0 * write_duration.as_secs_f64());
        
        println!("纾佺洏鍐欏叆鍚炲悙閲? {:.2} MB/s", write_throughput);
        
        // 楠岃瘉鏁版嵁鎸佷箙鍖栵紙閲嶅惎寮曟搸锛?        drop(engine);
        
        let start = Instant::now();
        let restarted_engine = PksEngine::open(temp_dir.path()).unwrap();
        let restart_duration = start.elapsed();
        
        println!("寮曟搸閲嶅惎鏃堕棿: {:?}", restart_duration);
        
        // 楠岃瘉鏁版嵁瀹屾暣鎬?        for i in 0..num_writes.min(10) {
            let key = format!("large_key_{}", i);
            let retrieved = restarted_engine.get(namespace, key.as_bytes()).unwrap();
            assert!(retrieved.is_some(), "閲嶅惎鍚庢暟鎹簲璇ュ畬鏁?);
            assert_eq!(retrieved.unwrap().len(), write_size);
        }
        
        // 鍩烘湰鎬ц兘瑕佹眰
        assert!(write_throughput >= 1.0, "纾佺洏鍐欏叆鍚炲悙閲忓簲璇?>= 1 MB/s");
    }

    /// 娴嬭瘯3.20锛氬苟鍙戞墿灞曟€ф祴璇?- 楠岃瘉骞跺彂鎵╁睍鎬?    #[test]
    fn test_concurrent_scalability() {
        let temp_dir = TempDir::new().unwrap();
        let engine = Arc::new(PksEngine::open(temp_dir.path()).unwrap());
        
        let namespace = "scalability_ns".to_string();
        let thread_counts = vec![1, 2, 4, 8];
        let operations_per_thread = 500;
        
        let mut throughputs = Vec::new();
        
        for thread_count in thread_counts {
            let start = Instant::now();
            let mut handles = vec![];
            
            for thread_id in 0..thread_count {
                let engine_clone = Arc::clone(&engine);
                let ns_clone = namespace.clone();
                
                let handle = std::thread::spawn(move || {
                    for i in 0..operations_per_thread {
                        let key = format!("scale_{}_thread_{}_key_{}", thread_count, thread_id, i);
                        let value = vec![0x42u8; 256];
                        let _ = engine_clone.insert(&ns_clone, key.as_bytes(), &value);
                    }
                });
                
                handles.push(handle);
            }
            
            for handle in handles {
                handle.join().unwrap();
            }
            
            let duration = start.elapsed();
            let total_operations = thread_count * operations_per_thread;
            let throughput = total_operations as f64 / duration.as_secs_f64();
            
            throughputs.push((thread_count, throughput));
            println!("绾跨▼鏁? {}, 鍚炲悙閲? {:.2} ops/s", thread_count, throughput);
        }
        
        // 楠岃瘉鎵╁睍鎬э細鍙屽€嶇嚎绋嬫暟搴旇甯︽潵鎺ヨ繎鍙屽€嶇殑鍚炲悙閲?        for i in 0..throughputs.len() - 1 {
            let (threads1, throughput1) = throughputs[i];
            let (threads2, throughput2) = throughputs[i + 1];
            
            let speedup = throughput2 / throughput1;
            let theoretical_speedup = threads2 as f64 / threads1 as f64;
            let efficiency = speedup / theoretical_speedup;
            
            println!("浠巤}绾跨▼鎵╁睍鍒皗}绾跨▼: 鍔犻€熸瘮 {:.2}x, 鏁堢巼 {:.2}%",
                     threads1, threads2, speedup, efficiency * 100.0);
            
            // 鏁堢巼涓嶅簲璇ュお浣庯紙鍏佽涓€瀹氱殑骞惰寮€閿€锛?            assert!(efficiency >= 0.5, "骞跺彂鎵╁睍鏁堢巼搴旇 >= 50%");
        }
    }
}
