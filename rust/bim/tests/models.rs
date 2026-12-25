//! Whole files: the example house, and any others in the folder that IFC_FOLDER names.

use bim::{Camera, Model, render};

const HOUSE: &[u8] = include_bytes!("../../fixtures/house.ifc");

fn save(model: &Model, to: &std::path::Path, camera: Camera) {
    let began = std::time::Instant::now();
    let p = render(model, &camera, 900, 600, [245; 3], |i| Some(model.parts[i].colour));
    println!("drawn in {:?}", began.elapsed());
    let bytes: Vec<u8> = p.pixels.iter().flatten().copied().collect();
    std::fs::write(to, [format!("P6 {} {} 255\n", p.width, p.height).as_bytes(), &bytes].concat()).unwrap();
}

#[test]
fn the_example_house() {
    let m = Model::read(HOUSE).unwrap();
    assert_eq!(m.skipped, 0);
    let count = |kind: &str| m.parts.iter().filter(|p| p.kind == kind).count();
    assert_eq!((count("Wall"), count("Window"), count("Beam"), count("Roof")), (12, 10, 12, 2));
    assert!(m.parts.iter().all(|p| !p.storey.is_empty() && !p.triangles.is_empty()));
    let ids: std::collections::HashSet<&str> = m.parts.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids.len(), m.parts.len());

    // Sizes come out in metres: the ground floor slab is 9 by 7 by 0.2.
    let slab = m.parts.iter().find(|p| p.name == "Ground floor slab").unwrap();
    let corners: Vec<[f32; 3]> = m.triangles[slab.triangles.clone()].iter().flatten().copied().collect();
    let size = |i: usize| {
        let all = || corners.iter().map(|c| c[i]);
        all().fold(f32::MIN, f32::max) - all().fold(f32::MAX, f32::min)
    };
    assert!((size(0) - 9.0).abs() < 1e-3 && (size(1) - 7.0).abs() < 1e-3 && (size(2) - 0.2).abs() < 1e-3);
    // The walls stand on that slab, inside its edges, and the windows are in the walls.
    let bounds = |name: &str, i: usize| {
        let p = m.parts.iter().find(|p| p.name == name).unwrap();
        let all = || m.triangles[p.triangles.clone()].iter().flatten().map(move |c| c[i]);
        (all().fold(f32::MAX, f32::min), all().fold(f32::MIN, f32::max))
    };
    for wall in ["South wall", "North wall", "West wall", "East wall"] {
        for i in [0, 1] {
            let (w, s) = (bounds(wall, i), bounds("Ground floor slab", i));
            assert!(w.0 >= s.0 - 1e-3 && w.1 <= s.1 + 1e-3, "{wall} {i} {w:?} {s:?}");
        }
    }
    let (window, wall) = (bounds("Window 1", 1), bounds("South wall", 1));
    assert!(window.0 > wall.0 && window.1 < wall.1, "{window:?} {wall:?}");
    // It can be seen and pointed at.
    let p = render(&m, &Camera::around(&m), 300, 200, [255; 3], |i| Some(m.parts[i].colour));
    assert!(p.part_at(150, 100).is_some() && p.part_at(0, 0).is_none());
}

#[test]
fn damaged_files_never_crash() {
    let text = String::from_utf8(HOUSE.to_vec()).unwrap();
    let mut n = 12345_u64;
    let mut random = |limit: usize| {
        n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (n >> 33) as usize % limit
    };
    let start = text.find("DATA;").unwrap() + 5;
    for round in 0..60 {
        let mut bytes = text.clone().into_bytes();
        for _ in 0..200 {
            // Mostly numbers, so that things point at the wrong things and sizes are silly.
            let at = start + random(bytes.len() - start);
            if bytes[at].is_ascii_digit() || random(10) == 0 {
                bytes[at] = b"0123456789-.,()'$#"[random(if round % 2 == 0 { 10 } else { 18 })];
            }
        }
        if let Ok(m) = Model::read(&bytes) {
            render(&m, &Camera::around(&m), 80, 60, [0; 3], |i| Some(m.parts[i].colour));
        }
    }
    // Something that is inside itself.
    let looped = "ISO-10303-21;DATA;#1=IFCLOCALPLACEMENT(#1,$);#2=IFCMAPPEDITEM(#3,$);#3=IFCREPRESENTATIONMAP($,#4);\
        #4=IFCSHAPEREPRESENTATION($,'Body','',(#2));#5=IFCPRODUCTDEFINITIONSHAPE($,$,(#4));\
        #6=IFCWALL('a',$,'W',$,$,#1,#5,$);#7=IFCBOOLEANRESULT(.UNION.,#7,#7);ENDSEC;";
    assert!(Model::read(looped.as_bytes()).is_err());
}

/// IFC_FOLDER=/some/folder cargo test -p bim folder -- --ignored --nocapture
#[test]
#[ignore = "needs a folder of files, and makes pictures for a person to look at"]
fn folder() {
    let folder = std::env::var_os("IFC_FOLDER").expect("IFC_FOLDER is a folder");
    for file in std::fs::read_dir(folder).unwrap().flatten().map(|f| f.path()) {
        if file.extension().is_none_or(|e| e != "ifc") {
            continue;
        }
        let bytes = std::fs::read(&file).unwrap();
        let began = std::time::Instant::now();
        match Model::read(&bytes) {
            Ok(m) => {
                let (parts, triangles) = (m.parts.len(), m.triangles.len());
                println!("{file:?}: {parts} parts, {triangles} triangles, {} skipped, {:?}", m.skipped, began.elapsed());
                save(&m, &file.with_extension("ppm"), Camera::around(&m));
            }
            Err(e) => println!("{file:?}: {e}"),
        }
    }
}
