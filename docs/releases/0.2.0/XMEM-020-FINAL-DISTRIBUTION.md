# LittleDOʳS 0.2.0 最終配布判定

Gate PS-I の資格証跡を引き継ぐ。最終配布候補は `b6131e81` の RC.4 を基点とし、バイナリはハッシュが一致するものを使用する。Core のソース、Audio 修正、CE# の締切、SAFE/MIXED の選択・実行経路に差分はない。

| 配布構成 | 判定 | 適用範囲 |
|---|---|---|
| **Standard / AUTO** | **CONDITIONAL-RELEASE** | PicoCalc RP2350 向けの唯一の通常配布。起動時に SAFE 基準の照合を行う。単一個体で得た機能試験の範囲と ELECTRICAL-PENDING を同梱し、PRODUCT 固定版の復旧手順を示す。 |
| **Compatibility / Recovery / PRODUCT** | **RELEASE-READY** | 別パッケージの PRODUCT 固定版。高速動作の適合性が不明な条件や、AUTO の使用中に障害が再発した場合の復帰先。 |
| **Developer / Diagnostic / STRETCH** | **CONDITIONAL-RELEASE** | 開発・診断用。一般配布の対象外。 |
| **Developer / Diagnostic / SAFE** | 診断補助 | 低速の基準転送。AUTO 内では下位プロファイルとして維持する。 |

## AUTO の採用範囲

正常起動、片方向の高速照合失敗、PRODUCT の照合失敗、SAFE の照合失敗、ID 拒否を PS-I で実機確認済み。各ログで STRETCH、MIXED、PRODUCT、SAFE、無効化への遷移を確認した。MIXED は Read 37.5 MHz / Write 75 MHz の組合せで、全 8 MiB 照合と LCD・Audio・SD 複合負荷を確認した。通常の AUTO が STRETCH を選択する動作は配布 ELF でも確認した。

選択後の PRODUCT/STRETCH は同じ PIO 命令、DMA チャネル・完了判定、CE# 締切、異常処理、周辺機器との資源競合条件を持つ。製品と同じ経路に SAFE クロス照合を加えた PS-I 診断 ELF の 60 分超の結果を援用する。PRODUCT は 3,606.360 s、STRETCH は 3,603.816 s、どちらも比較エラー 0。AUTO の旧耐久記録は 601.110 s、3,106,406,400 B 照合、370 回の SAFE クロス照合、比較エラー 0 の参考値。MIXED 固有の60分連続動作と AUTO 固有の60分完走は資格実績に含めない。

正常な 125–150 MHz の `clk_sys` と PIO/GPIO の排他所有が成立するとき、CE# Low のデジタル上限は 2.900 µs。これは高速 Read の電気的マージンの証明とは別である。起動時の照合は末尾 4 KiB に限られ、成功扱いの無音破損に対する ECC はない。出荷対象個体すべてについて、動作中に変化する温度・電圧や信号余裕まで含む75 MHzの保証はできない。通常配布を条件付きとする根拠は、同一バイナリで確認した起動時選択、検出済み障害の隔離、別配布の PRODUCT への復旧経路である。

検出可能なバス・DMA 異常は、不完全 Read のゼロ化、失敗領域の隔離、全ハンドル失効、SDK キャッシュの無効化、所有者へのエラー通知と PSRAM offline につながる。実行中に自動で安全な速度へ切り替える機能はなく、再起動で再評価する。障害が続く場合は Core-only の PRODUCT UF2 に切り替える。障害前の揮発性データは原本から読み直す。[復旧手順](RECOVERY-0.2.0.md) · [既知の制約](KNOWN-LIMITATIONS-0.2.0.md)

## 容量・書込み境界

RP2350 Family ID、UF2 のページ番号・重複、256 B ページ、4 KiB 消去セクター、ELF の各 Flash セグメントの内容を検証した。Core の許可範囲は `[0x10000000, 0x10040000)`。4構成の UF2 消去終端はいずれもパーティション内。7,168 B の予算は UF2 ページ境界で判定する。

| 構成 | UF2 終端（排他） | 消去セクター終端（排他） | UF2 ページ後の空き |
|---|---:|---:|---:|
| AUTO | `0x1003E100` | `0x1003F000` | 7,936 B |
| PRODUCT / STRETCH / SAFE | `0x1003DD00` | `0x1003E000` | 8,960 B |

静的 SRAM は 108,248 B、GENERAL の XAP Arena は 323,584 B。Core の最適化や再ビルドは行わず、旧 RC.4 の全 manifest を再照合した。既存の LittleFS 初期構築イメージは書込み用 UF2 と分けた。

## 証跡

USB Console の再接続試験は、旧耐久試験の条件に絞った。[USB Console 切り分け](XMEM-020-USB-CONSOLE-TRIAGE.md)

起動選択・安全性は PS-I の `XMEM-RC4-SAFETY-CLOSURE.md`、障害復旧は `XMEM-RC4-RECOVERY-QUALIFICATION.md`、耐久は `XMEM-RC4-ENDURANCE.md` を参照。外部 XLINK peer との実機相互接続と 6 時間以上の追加耐久は **PENDING**。物理波形、正確な部品の温度グレード、PVT は **ELECTRICAL-PENDING**。
