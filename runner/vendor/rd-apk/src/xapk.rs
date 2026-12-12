//! XAPK: bundle de splits (`manifest.json` + APKs de split + OBB opcionais).
//!
//! Um `.xapk` é um ZIP sem `AndroidManifest.xml` na raiz. O `manifest.json`
//! lista os APKs (`split_apks`, com `id`: `base` ou `config.*`/`feature.*`) e
//! as expansões OBB (`expansions`). O split `base` é o APK que `Apk::open`
//! devolve; os demais ficam em [`Xapk::splits`] e participam do inventário
//! de `rd inspect --json` via [`Xapk::split_summaries`].
//!
//! Os DEX e bibliotecas nativas (`lib/<abi>/*.so`) dos splits são mesclados no
//! APK retornado (`Apk::split_dex` / `Apk::split_native` / `Apk::abis`) para
//! montagem em execução (`rd test`, `rd app`, `rd mcp`).

use crate::zip::Zip;
use crate::{Apk, RdError, RdResult};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Nome do manifesto do bundle dentro do ZIP.
pub const BUNDLE_MANIFEST: &str = "manifest.json";
/// Id de split que representa o APK base (convenção XAPK/APKPure).
pub const BASE_SPLIT_ID: &str = "base";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XapkManifest {
    #[serde(default)]
    pub xapk_version: Option<serde_json::Value>,
    #[serde(default)]
    pub package_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version_name: Option<String>,
    #[serde(default)]
    pub version_code: Option<serde_json::Value>,
    #[serde(default)]
    pub min_sdk_version: Option<serde_json::Value>,
    #[serde(default)]
    pub split_apks: Vec<SplitEntry>,
    #[serde(default)]
    pub expansions: Vec<Expansion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitEntry {
    pub file: String,
    #[serde(default)]
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expansion {
    pub file: String,
    #[serde(default)]
    pub install_location: Option<String>,
}

/// Um split já parseado como APK.
#[derive(Debug, Clone, Serialize)]
pub struct LoadedSplit {
    pub id: String,
    pub file: String,
    pub apk: Apk,
}

/// Bundle XAPK completo.
#[derive(Debug, Clone, Serialize)]
pub struct Xapk {
    pub manifest: XapkManifest,
    /// Todos os splits listados, na ordem do manifesto (inclui o base).
    pub splits: Vec<LoadedSplit>,
    /// Índice do split base em `splits`.
    pub base_index: usize,
    /// Arquivos OBB listados em `expansions` e presentes no ZIP.
    pub obbs: Vec<String>,
}

/// Resumo serializável de um split (sem o APK inteiro).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SplitSummary {
    pub id: String,
    pub file: String,
    pub base: bool,
    pub dex_files: usize,
    pub native_libs: usize,
    pub abis: Vec<String>,
    pub res_count: usize,
}

/// `true` quando o ZIP é um bundle XAPK (manifest.json sem AndroidManifest.xml).
pub fn is_bundle(zip: &Zip) -> bool {
    zip.contains(BUNDLE_MANIFEST) && !zip.contains("AndroidManifest.xml")
}

/// Máximo de splits aceitos em um único XAPK (anti-amplificação de memória/CPU).
pub const MAX_SPLITS: usize = 64;
/// Teto acumulado de bytes descomprimidos somando todos os splits de um XAPK.
pub const MAX_TOTAL_SPLIT_BYTES: u64 = 512 * 1024 * 1024;

impl Xapk {
    /// Abre um `.xapk` do disco.
    pub fn open(path: &Path) -> RdResult<Xapk> {
        let zip = Zip::open(path)?;
        if !is_bundle(&zip) {
            return Err(RdError::invalid_format(format!(
                "{} não é um XAPK (manifest.json ausente ou AndroidManifest.xml na raiz)",
                path.display()
            )));
        }
        Self::from_zip(&zip)
    }

    /// Lê o bundle a partir de um ZIP já aberto.
    pub fn from_zip(zip: &Zip) -> RdResult<Xapk> {
        let raw = zip.read(BUNDLE_MANIFEST)?;
        let manifest: XapkManifest = serde_json::from_slice(&raw)
            .map_err(|e| RdError::parse(format!("manifest.json do XAPK inválido: {e}")))?;
        if manifest.split_apks.is_empty() {
            return Err(RdError::invalid_format(
                "XAPK sem split_apks no manifest.json",
            ));
        }
        if manifest.split_apks.len() > MAX_SPLITS {
            return Err(RdError::invalid_format(format!(
                "XAPK declara {} splits, excedendo o teto de {MAX_SPLITS}",
                manifest.split_apks.len()
            )));
        }

        let mut splits = Vec::with_capacity(manifest.split_apks.len());
        let mut seen_files = std::collections::HashSet::with_capacity(manifest.split_apks.len());
        let mut total_bytes: u64 = 0;
        for entry in &manifest.split_apks {
            if !seen_files.insert(entry.file.as_str()) {
                return Err(RdError::invalid_format(format!(
                    "XAPK referencia o mesmo split {:?} mais de uma vez",
                    entry.file
                )));
            }
            let Some(ze) = zip.find(&entry.file) else {
                return Err(RdError::missing_entry(entry.file.clone()));
            };
            let declared_total = total_bytes.saturating_add(ze.uncompressed_size);
            if declared_total > MAX_TOTAL_SPLIT_BYTES {
                return Err(RdError::invalid_format(format!(
                    "XAPK excede o teto acumulado de {MAX_TOTAL_SPLIT_BYTES} bytes de splits"
                )));
            }
            let bytes = zip.read_entry(ze)?;
            let sz = bytes.len() as u64;
            total_bytes = total_bytes.saturating_add(sz);
            if total_bytes > MAX_TOTAL_SPLIT_BYTES {
                return Err(RdError::invalid_format(format!(
                    "XAPK excede o teto acumulado de {MAX_TOTAL_SPLIT_BYTES} bytes de splits"
                )));
            }
            let split_zip = Zip::parse(bytes)?;
            if is_bundle(&split_zip) {
                return Err(RdError::invalid_format(format!(
                    "nested XAPK split {:?} is not supported",
                    entry.file
                )));
            }
            let apk = Apk::from_zip_single(split_zip, sz)?;
            splits.push(LoadedSplit {
                id: entry.id.clone(),
                file: entry.file.clone(),
                apk,
            });
        }

        let base_index = splits
            .iter()
            .position(|s| s.id == BASE_SPLIT_ID)
            .ok_or_else(|| {
                RdError::invalid_format("XAPK sem split base (id \"base\" em split_apks)")
            })?;

        let mut obbs = Vec::new();
        for exp in &manifest.expansions {
            if zip.contains(&exp.file) {
                obbs.push(exp.file.clone());
            }
        }

        Ok(Xapk {
            manifest,
            splits,
            base_index,
            obbs,
        })
    }

    /// Split base (APK principal do app).
    pub fn base(&self) -> &Apk {
        &self.splits[self.base_index].apk
    }

    /// Consome o bundle e devolve o APK base. Os DEX e bibliotecas nativas
    /// dos demais splits viram `Apk::split_dex` / `Apk::split_native` (e suas
    /// ABIs são agregadas em `Apk::abis`) para montagem na execução.
    pub fn into_base(self) -> Apk {
        let base_index = self.base_index;
        let mut base = None;
        let mut extra_dex = Vec::new();
        let mut extra_native = Vec::new();
        let mut extra_abis = Vec::new();
        for (i, split) in self.splits.into_iter().enumerate() {
            if i == base_index {
                base = Some(split.apk);
            } else {
                for abi in split.apk.abis {
                    if !extra_abis.contains(&abi) {
                        extra_abis.push(abi);
                    }
                }
                let has_dex = !split.apk.dex_files.is_empty();
                let has_native = !split.apk.native_libs.is_empty();
                if has_dex && has_native {
                    extra_native.push(crate::SplitNativeSource {
                        split_id: split.id.clone(),
                        native_libs: split.apk.native_libs,
                        zip: split.apk.zip.clone(),
                    });
                    extra_dex.push(crate::SplitDexSource {
                        split_id: split.id,
                        dex_files: split.apk.dex_files,
                        zip: split.apk.zip,
                    });
                } else if has_dex {
                    extra_dex.push(crate::SplitDexSource {
                        split_id: split.id,
                        dex_files: split.apk.dex_files,
                        zip: split.apk.zip,
                    });
                } else if has_native {
                    extra_native.push(crate::SplitNativeSource {
                        split_id: split.id,
                        native_libs: split.apk.native_libs,
                        zip: split.apk.zip,
                    });
                }
            }
        }
        let mut base = base.expect("base_index dentro de splits (validado em from_zip)");
        for abi in extra_abis {
            if !base.abis.contains(&abi) {
                base.abis.push(abi);
            }
        }
        base.split_dex = extra_dex;
        base.split_native = extra_native;
        base
    }

    /// Resumo por split para o `inspect`.
    pub fn split_summaries(&self) -> Vec<SplitSummary> {
        self.splits
            .iter()
            .enumerate()
            .map(|(i, s)| SplitSummary {
                id: s.id.clone(),
                file: s.file.clone(),
                base: i == self.base_index,
                dex_files: s.apk.dex_files.len(),
                native_libs: s.apk.native_libs.len(),
                abis: s.apk.abis.clone(),
                res_count: s.apk.res_count,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{minimal_manifest_axml, stored_zip};

    /// APK mínimo (ZIP com AndroidManifest.xml) para um split.
    fn apk_for(package: &str) -> Vec<u8> {
        stored_zip(&[("AndroidManifest.xml", &minimal_manifest_axml(package))])
    }

    fn manifest_json(files: &[(&str, &str)], obbs: &[&str]) -> Vec<u8> {
        let splits: Vec<serde_json::Value> = files
            .iter()
            .map(|(file, id)| serde_json::json!({ "file": file, "id": id }))
            .collect();
        let exp: Vec<serde_json::Value> = obbs
            .iter()
            .map(|f| serde_json::json!({ "file": f, "install_location": "shared_storage" }))
            .collect();
        serde_json::to_vec(&serde_json::json!({
            "xapk_version": 2,
            "package_name": "com.example.game",
            "name": "Example",
            "version_name": "1.2.3",
            "version_code": "123",
            "min_sdk_version": "21",
            "split_apks": splits,
            "expansions": exp,
        }))
        .unwrap()
    }

    fn bundle(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let refs: Vec<(&str, &[u8])> = entries.iter().map(|(n, b)| (*n, b.as_slice())).collect();
        stored_zip(&refs)
    }

    /// ADR 022: o DEX de um split de feature entra na execução (`split_dex`),
    /// com o ZIP do próprio split; o base continua sendo o split de `base`.
    #[test]
    fn into_base_carries_split_dex_for_execution() {
        let pkg = "com.example.game";
        let base = stored_zip(&[
            ("AndroidManifest.xml", &minimal_manifest_axml(pkg)),
            ("classes.dex", b"dex-base"),
        ]);
        let feature = stored_zip(&[
            ("AndroidManifest.xml", &minimal_manifest_axml(pkg)),
            ("classes2.dex", b"dex-feature"),
        ]);
        let cfg = apk_for(pkg);
        let mf = manifest_json(
            &[
                ("com.example.game.apk", "base"),
                ("feature.apk", "feature"),
                ("config.arm64.apk", "config.arm64"),
            ],
            &[],
        );
        let bytes = bundle(&[
            ("manifest.json", mf),
            ("com.example.game.apk", base),
            ("feature.apk", feature),
            ("config.arm64.apk", cfg),
        ]);
        let (apk, summaries) = Apk::from_bytes_with_splits(bytes).unwrap();
        assert!(summaries.is_some());
        assert_eq!(apk.dex_files, vec!["classes.dex".to_string()]);
        assert_eq!(apk.split_dex.len(), 1, "só o split de feature tem DEX");
        let src = &apk.split_dex[0];
        assert_eq!(src.split_id, "feature");
        assert_eq!(src.dex_files, vec!["classes2.dex".to_string()]);
        let entry = src
            .zip
            .find("classes2.dex")
            .expect("DEX do split no ZIP do split");
        assert_eq!(src.zip.read_entry(entry).unwrap(), b"dex-feature".to_vec());
        // o base continua lendo o próprio DEX, não o do split
        let base_entry = apk.zip.find("classes.dex").unwrap();
        assert_eq!(
            apk.zip.read_entry(base_entry).unwrap(),
            b"dex-base".to_vec()
        );
    }

    #[test]
    fn detects_bundle_and_loads_base_split() {
        let base = apk_for("com.example.game");
        let cfg = apk_for("com.example.game");
        let mf = manifest_json(
            &[
                ("com.example.game.apk", "base"),
                ("config.arm64.apk", "config.arm64"),
            ],
            &[],
        );
        let bytes = bundle(&[
            ("manifest.json", mf),
            ("com.example.game.apk", base.clone()),
            ("config.arm64.apk", cfg),
        ]);
        let zip = Zip::parse(bytes.clone()).unwrap();
        assert!(is_bundle(&zip));

        let x = Xapk::from_zip(&zip).unwrap();
        assert_eq!(x.manifest.package_name, "com.example.game");
        assert_eq!(x.splits.len(), 2);
        assert_eq!(x.base_index, 0);
        let summaries = x.split_summaries();
        assert!(summaries[0].base);
        assert!(!summaries[1].base);

        // Apk::from_bytes sobre o bundle devolve o split base.
        let apk = Apk::from_bytes(bytes).unwrap();
        assert_eq!(apk.manifest.package, "com.example.game");
    }

    #[test]
    fn install_path_reports_every_split_and_uses_base() {
        let mf = manifest_json(
            &[
                ("config.arm64.apk", "config.arm64"),
                ("com.example.game.apk", "base"),
                ("feature.apk", "feature.levels"),
            ],
            &[],
        );
        let bytes = bundle(&[
            ("manifest.json", mf),
            ("config.arm64.apk", apk_for("com.example.game")),
            ("com.example.game.apk", apk_for("com.example.game")),
            ("feature.apk", apk_for("com.example.game")),
        ]);
        let (apk, splits) = Apk::from_bytes_with_splits(bytes).unwrap();
        assert_eq!(apk.manifest.package, "com.example.game");
        let splits = splits.expect("bundle must report its splits");
        assert_eq!(splits.len(), 3);
        assert_eq!(splits.iter().filter(|s| s.base).count(), 1);
        assert!(splits.iter().any(|s| s.id == "feature.levels" && !s.base));
    }

    #[test]
    fn plain_apk_reports_no_splits() {
        let (apk, splits) = Apk::from_bytes_with_splits(apk_for("com.example.plain")).unwrap();
        assert_eq!(apk.manifest.package, "com.example.plain");
        assert!(splits.is_none());
    }

    #[test]
    fn base_is_selected_by_id_not_by_position() {
        let mf = manifest_json(
            &[("config.xxhdpi.apk", "config.xxhdpi"), ("app.apk", "base")],
            &[],
        );
        let bytes = bundle(&[
            ("manifest.json", mf),
            ("config.xxhdpi.apk", apk_for("com.example.game")),
            ("app.apk", apk_for("com.example.base")),
        ]);
        let x = Xapk::from_zip(&Zip::parse(bytes).unwrap()).unwrap();
        assert_eq!(x.base_index, 1);
        assert_eq!(x.base().manifest.package, "com.example.base");
    }

    #[test]
    fn lists_obb_expansions_present_in_zip() {
        let mf = manifest_json(
            &[("app.apk", "base")],
            &[
                "main.42.com.example.game.obb",
                "patch.42.com.example.game.obb",
            ],
        );
        let bytes = bundle(&[
            ("manifest.json", mf),
            ("app.apk", apk_for("com.example.game")),
            ("main.42.com.example.game.obb", vec![0u8; 16]),
        ]);
        let x = Xapk::from_zip(&Zip::parse(bytes).unwrap()).unwrap();
        assert_eq!(x.obbs, vec!["main.42.com.example.game.obb".to_string()]);
    }

    #[test]
    fn missing_split_file_is_reported() {
        let mf = manifest_json(&[("app.apk", "base"), ("gone.apk", "config.hdpi")], &[]);
        let bytes = bundle(&[
            ("manifest.json", mf),
            ("app.apk", apk_for("com.example.game")),
        ]);
        let err = Xapk::from_zip(&Zip::parse(bytes).unwrap()).unwrap_err();
        assert!(err.cause.contains("gone.apk"), "{}", err.cause);
    }

    #[test]
    fn bundle_without_base_split_is_rejected() {
        let mf = manifest_json(&[("cfg.apk", "config.hdpi")], &[]);
        let bytes = bundle(&[
            ("manifest.json", mf),
            ("cfg.apk", apk_for("com.example.game")),
        ]);
        let err = Xapk::from_zip(&Zip::parse(bytes).unwrap()).unwrap_err();
        assert!(err.cause.contains("split base"), "{}", err.cause);
    }

    #[test]
    fn apk_with_root_manifest_is_not_a_bundle() {
        let bytes = bundle(&[
            (
                "AndroidManifest.xml",
                minimal_manifest_axml("com.example.game"),
            ),
            ("manifest.json", b"{}".to_vec()),
        ]);
        assert!(!is_bundle(&Zip::parse(bytes).unwrap()));
    }

    #[test]
    fn invalid_manifest_json_is_a_parse_error() {
        let bytes = bundle(&[("manifest.json", b"{not json".to_vec())]);
        let err = Xapk::from_zip(&Zip::parse(bytes).unwrap()).unwrap_err();
        assert!(err.cause.contains("manifest.json"), "{}", err.cause);
    }

    #[test]
    fn into_base_merges_split_native_libs_and_abis() {
        let pkg = "com.example.game";
        let base = apk_for(pkg);
        let abi_split = stored_zip(&[
            ("AndroidManifest.xml", &minimal_manifest_axml(pkg)),
            ("lib/arm64-v8a/libgame.so", b"\x7fELFnative"),
        ]);
        let mf = manifest_json(
            &[
                ("base.apk", "base"),
                ("config.arm64_v8a.apk", "config.arm64_v8a"),
            ],
            &[],
        );
        let bytes = bundle(&[
            ("manifest.json", mf),
            ("base.apk", base),
            ("config.arm64_v8a.apk", abi_split),
        ]);
        let (apk, _summaries) = Apk::from_bytes_with_splits(bytes).unwrap();
        assert_eq!(apk.abis, vec!["arm64-v8a".to_string()]);
        assert_eq!(apk.split_native.len(), 1);
        let all = apk.all_native_libs();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].1, "lib/arm64-v8a/libgame.so");
        assert_eq!(all[0].0.read(all[0].1).unwrap(), b"\x7fELFnative");
    }

    #[test]
    fn nested_xapk_split_is_rejected() {
        let inner = bundle(&[
            ("manifest.json", manifest_json(&[("b.apk", "base")], &[])),
            ("b.apk", apk_for("com.example.nested")),
        ]);
        let outer = bundle(&[
            (
                "manifest.json",
                manifest_json(&[("inner.xapk", "base")], &[]),
            ),
            ("inner.xapk", inner),
        ]);
        let err = Xapk::from_zip(&Zip::parse(outer).unwrap()).unwrap_err();
        assert!(err.cause.contains("nested XAPK"), "{}", err.cause);
    }

    #[test]
    fn duplicate_split_file_and_excess_split_count_are_rejected() {
        let base_apk = apk_for("com.example.dup");
        let dup_pairs = [("base.apk", "base"), ("base.apk", "config.dup")];
        let dup_bundle = bundle(&[
            ("manifest.json", manifest_json(&dup_pairs, &[])),
            ("base.apk", base_apk.clone()),
        ]);
        let err = Xapk::from_zip(&Zip::parse(dup_bundle).unwrap()).unwrap_err();
        assert_eq!(err.code, "INVALID_FORMAT");

        let mut entries: Vec<(String, String)> = vec![("base.apk".into(), "base".into())];
        for i in 0..MAX_SPLITS {
            entries.push((format!("split_{i}.apk"), format!("config.{i}")));
        }
        let pairs: Vec<(&str, &str)> = entries
            .iter()
            .map(|(f, id)| (f.as_str(), id.as_str()))
            .collect();
        let over_bundle = bundle(&[
            ("manifest.json", manifest_json(&pairs, &[])),
            ("base.apk", base_apk),
        ]);
        let err = Xapk::from_zip(&Zip::parse(over_bundle).unwrap()).unwrap_err();
        assert_eq!(err.code, "INVALID_FORMAT");
    }
}
