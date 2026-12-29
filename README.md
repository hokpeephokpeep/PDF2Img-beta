<div align="center">
  <img src="icon/pdf.ico" width="72" alt="PDF2Img-Beta Icon" />
  <h1>PDF2Img-Beta</h1>
  <p>
    <strong>โปรแกรมแปลงไฟล์ PDF จาก Vector เป็น Raster อย่างแม่นยำ</strong><br/>
    ช่วยให้เอกสารแสดงผลได้ถูกต้องตรงกันบนทุกอุปกรณ์ ในระดับความละเอียดที่เหมาะสมกับการใช้งานจริง<br/>
    พร้อมช่วยปกป้องไฟล์ Vector ต้นฉบับความละเอียดสูงจากการนำไปใช้งานต่อโดยไม่ได้รับอนุญาต
  </p>
  <p>
    <em>A precision Vector-to-Raster PDF converter built with Rust &amp; Ghostscript — ensuring consistent, accurate rendering across every device at the exact resolution you need, while protecting high-resolution source vector artwork from unauthorized reuse.</em>
  </p>
</div>

---

<div align="center">
  <img src="docs/screenshot.png" alt="PDF2Img-Beta Screenshot" width="840" />
</div>

---

## ✨ จุดเด่นหลัก (Key Features)

- **⚡ Native Rust Engine**: พัฒนาด้วย Rust + `eframe`/`egui` เปิดโปรแกรมไว ไม่ต้องติดตั้ง Python หรือ Runtime เพิ่มเติม
- **🎨 แม่นยำทั้งงานพิมพ์และหน้าจอ (Color-Accurate Prepress)**:
  - **CMYK (`pdfimage32`)**: รักษาค่าสี **Multiply / Overprint** และสีดำ **K-only** (`-dOverprint=/simulate`, `-dKPreserve=2`) ไม่ให้เพี้ยนหรือถูกถอดออก
  - **True RGB (`pdfimage24`)**: แปลงสีจาก CMYK / ICC Profile เป็น **True RGB (`DeviceRGB`)** อย่างถูกต้องแม่นยำด้วย ICC Color Management
  - **Original Color**: ตรวจจับ Color Space ต้นฉบับ (CMYK / RGB) ของไฟล์ PDF ให้อัตโนมัติ
  - **Grayscale (`pdfimage8`)**: แปลงเป็นโทนสีเทาสำหรับเอกสารขาว-ดำ
- **📧 โหมด For Mail (< 20 MB Auto-Compress)**: ค้นหาค่า DPI ที่ดีที่สุด (72–1200 DPI) แบบ Binary Search พร้อมสุ่มตรวจหลายหน้าเพื่อให้ขนาดไฟล์ไม่เกิน 20 MB
- **🚀 Multi-Core Auto-Threads**: คำนวณจำนวนเธรดประมวลผลหลายหน้าพร้อมกันอัตโนมัติตามจำนวน CPU และความละเอียด DPI
- **🇹🇭 รองรับภาษาไทยสมบูรณ์**:
  - รองรับชื่อไฟล์และโฟลเดอร์ภาษาไทย / Unicode (staging ผ่าน ASCII temp path สำหรับ Ghostscript)
  - ระบบจัดตำแหน่งสระบนและวรรณยุกต์ 2 ชั้นใน UI ไม่ให้สระจม
- **🌓 ธีมมืด / สว่าง & สลับภาษา TH / EN**: ปรับได้ทันทีจากเมนู Hamburger (`☰`) พร้อมจดจำค่า UI ใน `config/ui_settings.json`

---

## 📐 โปรไฟล์ความละเอียด (Presets)

| Preset | DPI / Target | เหมาะสำหรับ |
| :--- | :---: | :--- |
| **Small** | `150 DPI` | เอกสารทั่วไปที่ต้องการไฟล์ขนาดเล็ก |
| **Preview** | `200 DPI` | ตรวจงาน / ส่งปรู๊ฟเบื้องต้น |
| **Print** | `300 DPI` | งานพิมพ์มาตรฐาน (ค่าเริ่มต้น) |
| **Print Pro** | `600 DPI` | งานพิมพ์ละเอียดสูง |
| **Print Pro Max** | `1200 DPI` | ความคมชัดสูงสุดระดับ Archival |
| **For Mail** | `< 20 MB` | ปรับความละเอียดอัตโนมัติให้แนบอีเมลได้ |
| **For Screen** | `144 DPI` | แสดงผลบนหน้าจอความละเอียดสูง |

---

## 🛠️ การ Build จาก Source (Windows)

**ข้อกำหนด:** Rust Toolchain (`1.75+`) และโฟลเดอร์ `gs_bin/` (Ghostscript `gswin64c.exe`)

```powershell
# รัน Unit Tests
cargo test

# คอมไพล์รุ่น Release (พร้อมฝังไอคอนจาก icon/pdf.ico)
cargo build --release
```

ไฟล์ที่คอมไพล์แล้วจะอยู่ที่ `target\release\pdf2img.exe` (สามารถคัดลอกมาวางคู่กับ `gs_bin\` และ `icon\` เป็น `PDF2Img.exe` เพื่อใช้งานแบบ Portable ได้ทันที)

---

<div align="center">
  <sub>© tonwtch • <a href="https://github.com/hokpeephokpeep/PDF2Img-beta">GitHub: hokpeephokpeep/PDF2Img-beta</a></sub>
</div>
