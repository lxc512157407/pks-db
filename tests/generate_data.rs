use std::fs::File;
use std::io::{BufWriter, Write};
use std::time::Instant;

fn main() {
    let total = 5_000_000;
    let path = "test_data_500w.txt";

    println!("开始生成 {} 条数据到 {} ...", total, path);
    let start = Instant::now();

    let file = File::create(path).unwrap();
    let mut writer = BufWriter::with_capacity(8 * 1024 * 1024, file);

    // 写入表头
    writeln!(writer, "id,name,score,age,city").unwrap();

    for i in 0..total {
        writeln!(
            writer,
            "{},user_{},{:.2},{},city_{}",
            i,
            i,
            (i as f64 * std::f64::consts::PI) % 1000.0,
            (i % 80) + 18,
            i % 500
        )
        .unwrap();

        if (i + 1) % 1_000_000 == 0 {
            println!("已生成 {} 万条...", (i + 1) / 10_000);
        }
    }

    writer.flush().unwrap();
    let duration = start.elapsed();

    let file_size = std::fs::metadata(path).unwrap().len();
    let mb = file_size as f64 / (1024.0 * 1024.0);

    println!();
    println!("╔══════════════════════════════════════════╗");
    println!("║          数据生成完成                     ║");
    println!("╠══════════════════════════════════════════╣");
    println!("║  数据量: {} 条                    ", total);
    println!("║  文件大小: {:.2} MB                     ", mb);
    println!("║  耗时: {:.2?}                     ", duration);
    println!(
        "║  生成速率: {:.0} 条/秒               ",
        total as f64 / duration.as_secs_f64()
    );
    println!("╚══════════════════════════════════════════╝");
}
