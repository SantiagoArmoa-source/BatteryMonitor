use battery_monitor::providers::oem_mice::{
    build_oem64_battery_request, parse_oem64_battery_response, OEM_CMD40_VIDS,
};
use battery_monitor::providers::redragon::{
    build_compx_battery_request, build_compx_cmd_request, parse_compx_battery_response,
    COMPX_REPORT_ID, COMPX_VIDS,
};
use hidapi::{DeviceInfo, HidApi};

fn main() {
    println!("=== Probe Mouses 2.4 GHz (CompX 0x3554/0x25A7/0x373B y OEM 0x1D57/0x3151) ===");
    println!("Asegurate de tener el mouse activo/moviendose y el software oficial cerrado.\n");

    let api = match HidApi::new() {
        Ok(api) => api,
        Err(e) => {
            eprintln!("Error inicializando HidApi: {e}");
            return;
        }
    };

    let all_devices: Vec<&DeviceInfo> = api.device_list().collect();
    let oem_devices: Vec<&DeviceInfo> = all_devices
        .iter()
        .copied()
        .filter(|d| OEM_CMD40_VIDS.contains(&d.vendor_id()) && d.usage_page() >= 0xFF00)
        .collect();
    if !oem_devices.is_empty() {
        println!(
            "Se encontraron {} interfaces OEM 64B (Attack Shark X11 / Ajazz):\n",
            oem_devices.len()
        );
        let req64 = build_oem64_battery_request();
        for (idx, info) in oem_devices.iter().enumerate() {
            print_device_info(idx, info);
            if let Ok(dev) = info.open_device(&api) {
                if dev.send_feature_report(&req64).is_ok() {
                    let mut fbuf = [0u8; 65];
                    fbuf[0] = 0x05;
                    if let Ok(n) = dev.get_feature_report(&mut fbuf) {
                        if n > 0 {
                            let slice = &fbuf[..n.min(fbuf.len())];
                            println!(
                                "  [OEM64 feature] Recibidos {n} bytes -> {:?}",
                                parse_oem64_battery_response(slice)
                            );
                        } else {
                            println!("  [OEM64 feature] 0 bytes recibidos.");
                        }
                    }
                }
            }
        }
        println!();
    }

    let compx_devices: Vec<&DeviceInfo> = all_devices
        .iter()
        .copied()
        .filter(|d| COMPX_VIDS.contains(&d.vendor_id()))
        .collect();

    if compx_devices.is_empty() {
        println!("No se encontraron dispositivos HID con VID CompX (0x3554, 0x25A7 o 0x373B).");
        println!("Verifica que el dongle 2.4 GHz este conectado y el software oficial cerrado.");
        println!("\nDispositivos HID con usage_page >= 0xFF00 detectados en el sistema:");
        let mut any_vendor = false;
        for (idx, d) in all_devices
            .iter()
            .filter(|d| d.usage_page() >= 0xFF00)
            .enumerate()
        {
            any_vendor = true;
            print_device_info(idx, d);
        }
        if !any_vendor {
            println!("  (Ninguno)");
        }
        return;
    }

    println!(
        "Se encontraron {} interfaces HID con VID CompX (0x3554 / 0x25A7):\n",
        compx_devices.len()
    );

    for (idx, info) in compx_devices.iter().enumerate() {
        print_device_info(idx, info);
    }

    let mut vendor_interfaces: Vec<&DeviceInfo> = compx_devices
        .into_iter()
        .filter(|d| d.usage_page() >= 0xFF00)
        .collect();

    if vendor_interfaces.is_empty() {
        println!("\nNinguna interfaz encontrada tiene usage_page >= 0xFF00.");
        return;
    }

    vendor_interfaces.sort_by_key(|d| if d.usage_page() == 0xFF02 { 0 } else { 1 });

    let req = build_compx_battery_request();
    println!("\nPaquete CompX 0x04 (GetBattery, 17 bytes):");
    print_hex_indexed(&req);

    for (idx, info) in vendor_interfaces.iter().enumerate() {
        println!(
            "\n--- Probando interfaz Vendor Defined #{} (VID:{:04X} PID:{:04X} usage_page:0x{:04X} usage:0x{:04X}) ---",
            idx,
            info.vendor_id(),
            info.product_id(),
            info.usage_page(),
            info.usage()
        );

        let device = match info.open_device(&api) {
            Ok(dev) => dev,
            Err(e) => {
                println!("  No se pudo abrir la interfaz: {e}");
                continue;
            }
        };

        let mut needs_cmd03_diag = false;

        // Intento 1: Output Report + Input Report (cmd 0x04)
        match device.write(&req) {
            Ok(written) => {
                println!("  [Intento 1 - write 0x04] Enviados {written} bytes.");
                let mut buf = [0u8; 65];
                for read_try in 0..3 {
                    buf.fill(0);
                    match device.read_timeout(&mut buf, 500) {
                        Ok(n) if n > 0 => {
                            let slice = &buf[..n.min(buf.len())];
                            println!("  [read #{read_try}] Recibidos {n} bytes:");
                            print_hex_indexed(slice);
                            print_parsed_details(slice);
                            needs_cmd03_diag = parse_compx_battery_response(slice).is_none();
                        }
                        Ok(_) => {
                            println!("  [read #{read_try}] Timeout (0 bytes).");
                            break;
                        }
                        Err(e) => {
                            println!("  [read #{read_try}] Error leyendo: {e}");
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                println!("  [Intento 1 - write 0x04] Error enviando: {e}");
            }
        }

        // Intento 2: Feature Report (cmd 0x04)
        match device.send_feature_report(&req) {
            Ok(()) => {
                println!("  [Intento 2 - send_feature_report 0x04] Enviado OK.");
                let mut fbuf = [0u8; 65];
                fbuf[0] = COMPX_REPORT_ID;
                match device.get_feature_report(&mut fbuf) {
                    Ok(n) if n > 0 => {
                        let slice = &fbuf[..n.min(fbuf.len())];
                        println!("  [get_feature_report] Recibidos {n} bytes:");
                        print_hex_indexed(slice);
                        print_parsed_details(slice);
                    }
                    Ok(_) => println!("  [get_feature_report] 0 bytes."),
                    Err(e) => println!("  [get_feature_report] Error: {e}"),
                }
            }
            Err(e) => {
                println!("  [Intento 2 - send_feature_report 0x04] Error: {e}");
            }
        }

        // Diagnostico adicional con comando CompX 0x03 (Online/Status) si 0x04 devolvio NAK/ceros
        if needs_cmd03_diag {
            let cmd03 = build_compx_cmd_request(0x03);
            println!("  [Diagnostico cmd 0x03] Enviando:");
            print_hex_indexed(&cmd03);
            if let Ok(written) = device.write(&cmd03) {
                println!("  [write 0x03] Enviados {written} bytes.");
                let mut buf = [0u8; 65];
                if let Ok(n) = device.read_timeout(&mut buf, 500) {
                    if n > 0 {
                        println!("  [read 0x03] Recibidos {n} bytes:");
                        print_hex_indexed(&buf[..n.min(buf.len())]);
                    } else {
                        println!("  [read 0x03] Timeout (0 bytes).");
                    }
                }
            }
        }
    }
}

fn print_parsed_details(slice: &[u8]) {
    if !slice.is_empty() && slice.iter().all(|&b| b == 0xFF) {
        println!("  -> Advertencia: buffer relleno con 0xFF (posible error/dispositivo ausente).");
        return;
    }
    if slice.len() >= 10 {
        let voltage_mv = u16::from_be_bytes([slice[8], slice[9]]);
        println!(
            "  -> Campos crudos: status=0x{:02X} | bateria={} | cargando={} | voltaje={} mV",
            slice[2], slice[6], slice[7], voltage_mv
        );
    }
    if let Some((lvl, chg)) = parse_compx_battery_response(slice) {
        println!("  -> Parseo CompX valido: bateria={lvl}% cargando={chg}");
    }
}

fn print_device_info(idx: usize, d: &DeviceInfo) {
    println!(
        "  [{idx}] VID:PID={:04X}:{:04X} | usage_page=0x{:04X} usage=0x{:04X} | iface={} | mfg={:?} | prod={:?} | path={:?}",
        d.vendor_id(),
        d.product_id(),
        d.usage_page(),
        d.usage(),
        d.interface_number(),
        d.manufacturer_string().unwrap_or(""),
        d.product_string().unwrap_or(""),
        d.path()
    );
}

fn print_hex_indexed(bytes: &[u8]) {
    print!(" ");
    for (i, b) in bytes.iter().enumerate() {
        print!(" [{:02}]={:02X}", i, b);
    }
    println!();
}
