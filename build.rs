fn main() {
    // Emit compile-time BUILD_DATE (UTC YYYY-MM-DD)
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d) = days_to_ymd((secs / 86400) as i64);
    println!("cargo:rustc-env=BUILD_DATE={:04}-{:02}-{:02}", y, m, d);

    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon/pdf.ico");
        res.set("ProductName", "PDF2Img-Beta");
        res.set("FileDescription", "PDF2Img-Beta");
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource failed: {}", e);
        }
    }
}

fn days_to_ymd(days_since_epoch: i64) -> (i64, i64, i64) {
    // Civil-from-days algorithm (Howard Hinnant)
    let z = days_since_epoch + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}
