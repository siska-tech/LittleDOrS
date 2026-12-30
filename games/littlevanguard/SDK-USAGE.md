# 公開SDKの使い方

対象はABI 1.0。 `native/src/main.rs` がCoreから渡された `Api` とコンテキストを使って、6引数の公開dispatchでやり取りします。`INIT`、`STEP`、`STOP`、`DEINIT` に合わせて資源を取得・返却します。

| SDK面 | 実装と用途 |
| --- | --- |
| `io::MONOTONIC` | ネイティブの30 Hz時計とフレーム間隔の計測 |
| Display 1.0 | `screen.rs` がRGB565の行を640 B以下で送り、PRESENTとPOLLで転送完了を確かめる |
| Input 1.0 | `keys.rs` がフォーカスとイベントを処理。PicoCalcの方向キーとASCII、USB HIDを同じ操作ビットに変換 |
| Audio 1.0 | `sound.rs` が16 kHzモノラルをACQUIREし、STATUSで残量を確認してWRITEを供給する |
| VFS 1.0 | `sound.rs` と `disk.rs` がアセットと保存を開き、読み出し、閉じる |
| VFS 1.1 | 書き込み許可とボリュームを確認してセーブを二重化。OPEN_EX / WRITE / SYNC / POLLを使う |
| VFS immutable | 利用できる場合は音声バンクをMAPし、終了時にUNMAP。SDパックには有限バッファの読み出しを使う |

ディスプレイと入力は必須です。音声デバイス、音声素材、書き込み可能な保存先は任意です。デバイスを利用できない場合は映像と操作でプレイでき、保存不可の場合はセッション内でスコアとステージ解放を維持します。

OSのデバイス実装、Coreのメモリー、PSRAMへの直接アクセスは依存関係に含めません。

