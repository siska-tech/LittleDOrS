# Gate PS-I 後の USB Console 切り分け

**判定。** 耐久用 XAP の実行中に USB Console を閉じると再接続の応答が遅れる現象を、配布用 AUTO Core と耐久用 AUTO Core の双方で再現した。再試験ではどちらも診断完了後に自力で復帰し、PS-I の再起動を要した無応答は再現しなかった。従って、遅延は耐久用 Core の追加処理に固有ではなく、元の無応答を診断プログラム固有または製品 Core の永続障害と断定する証拠はない。

## 元の事象

2027-01-01 11:44 JST、AUTO の耐久試験第10区間と直後の LCD・Audio・SD 複合診断が成功し、Console プロンプトが返った。直後にホストの PowerShell を中断した。実行スクリプトは次の診断を自動投入し、各 Shell コマンドは完了後に時刻を書き出す。次の `RUNWAIT` の実行中だった可能性があるが、投入の確証は残っていない。COM26/25 は列挙されていた。Console の応答・USB 経由の BOOTSEL 移行を確認できず、電源の入れ直し後に `VER` と PSRAM online を確認した。

## 再試験

同じ PicoCalc RP2350A A2、150 MHz、同じ `RUNWAIT /data/XMEMSTRS.XAP` を使った。各回で送信時刻を記録し、約11秒後にホスト側のシリアルポートを閉じるか、ホストプロセスを強制終了した。強制終了時に対象は Ctrl-C を受信していない。約2秒後に新しいハンドルで開き直し、診断結果、プロンプト、`VER`、`MEM`、既存 hello.xap を確認した。

| Core と中断方法 | 切断から COM 再オープンまで | 切断から `VER` 応答まで | 実機結果 |
|---|---:|---:|---|
| 配布用 AUTO、通常クローズ | 40.064 s | 47.839 s | 60.139 s、304,128 KiB、エラー0。再起動なしで復帰。 |
| 配布用 AUTO、ホスト強制終了 | 40.073 s | 49.110 s | 60.139 s、304,128 KiB、エラー0。再起動なしで復帰。 |
| 耐久用 AUTO、ホスト強制終了 | 40.056 s | 49.163 s | 60.114 s、303,360 KiB、エラー0。再起動なしで復帰。 |

待機を除く再オープンの所要は約38秒。実機で使用した配布用 AUTO の ELF SHA-256 は `2c1cdd6c4f60ef5dc211379766a7bbc873b23be76338f70ec72c3f0f17a1d9d6`。耐久用は `0e678b340611797f9c356b7bddd3bf6e79c99ccdedbf20c141136ea93c3ea36c`。後者だけが SAFE の定期クロス照合を実行する。いずれの回も実行後に 8 MiB PSRAM online と既存 hello.xap の起動を確認した。この試験は USB 再接続の切り分けであり、耐久時間の判定には加算しない。

## 原因の範囲と配布への影響

`boards/rp2040/src/lib.rs` の USB Shell は `RUNWAIT` で `wait_app` の完了を待つ。長い STEP 呼出しの間は Shell が別のコマンドを処理できない。 `tools/xmem-diag/src/main.rs` の耐久 XAP は、1 STEP あたり約1.25秒の同期転送を繰り返し、約60秒後に結果を返す。Windows の COM オープン遅延まで説明するには USB バスのトレースが必要で、今回そこまでは特定していない。

標準の LittleFS イメージに耐久用 XAP は含まれない。持続的な無応答は今回の配布用 Core で再現しなかったため、AUTO 採用の停止理由とはしない。既存の診断環境で `RUNWAIT` を使う場合は、実行終了とプロンプトを待ってから切断する。診断終了時刻を過ぎても戻らなければ再起動し、必要なら物理 BOOTSEL で Compatibility の Core UF2 を書き込む。

配布用 Compatibility UF2 の書込み・読戻しを実機で行い、PRODUCT 37.5 MHz、全8 MiB のミラー照合、既存 hello.xap の起動を確認した。既存 LittleFS を含む Core 外の Flash は開始時バックアップと一致した。試験の更新対象は Core のみで、SD への書込みは行っていない。終了時に実機を開始時の RC.2 Core に戻し、Core と Core 外の Flash をそれぞれバックアップと照合した。試験用スクリプトと出力は隔離 worktree の `target/usb-triage/`、旧事象は PS-I worktree の `target/ps-i/endurance-auto.log` に保存した。
