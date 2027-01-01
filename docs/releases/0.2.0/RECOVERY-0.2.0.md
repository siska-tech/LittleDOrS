# LittleDOʳS 0.2.0 — Compatibility / Recovery

AUTO で高速動作に問題が出た場合は、通常配布とは別の `littledors-0.2.0-picocalc-recovery.zip` を取得してください。対象は PicoCalc と Pico 2（RP2350、内蔵 Flash 4 MiB）の組合せです。PRODUCT 固定版は 150 MHz のシステムクロックで PSRAM を 37.5 MHz で使用します。

1. Recovery ZIP を展開し、`core-020-product.uf2` の SHA-256 を同梱の `SHA256SUMS.txt` と照合します。
2. Pico 2 を物理 BOOTSEL で起動します。BOOTSEL ボタンを押したまま USB で PC に接続し、起動用のドライブが表示されたら離します。USB Console が無応答でもこの手順を使用できます。
3. ドライブへ `core-020-product.uf2` をコピーします。Core 領域だけを書き換えるため、既存の LittleFS と SD を使って起動できます。
4. 再起動後に Console の `VER` と `MEM` を確認します。バージョン表示は資格確認済みの `0.2.0-rc.4` です。PSRAM 搭載機では `MEM` の PSRAM が online になっていることを確認します。
5. アプリを再起動し、保存済みの原本から作業データを読み直します。障害前の PSRAM データやハンドルは再利用できません。

AUTO の起動時診断が行う速度選択と、運用中の障害隔離は別の動作です。運用中に検出した異常で PSRAM がオフラインになった後、PRODUCT 固定版に切り替えるには上記の書込みを行います。
