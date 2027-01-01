# LittleDOʳS

**マイコンで動く携帯コンピューターのための、小さな実行環境。Rust 製。**

[![SISKA TECH, Independent Computing Lab](docs/images/siska-tech.svg)](https://siska-tech.github.io/)

[English](README.md)

LittleDOʳS は、Raspberry Pi Pico 2 を載せた ClockworkPi の PicoCalc を、ポケットに入る小さな
コンピューターにします。ホーム画面、エディタ、表計算、電卓、日本語入力、コマンド行があり、
SD カードに入れたプログラムがそのまま動きます。プログラムは誰でも作れます。

これは趣味のプロジェクトです。2000 年代の初め、P/ECE のような小さな携帯機には、自分のゲームを
作るための物が全部そろっていて、多くの人が作りました。あの楽しさを、今のマイコンでもう一度。
それが LittleDOʳS のねらいです。

**紹介動画（77 秒）：**

[![YouTube の LittleDOʳS 0.1.0 紹介動画](docs/images/video.png)](https://youtu.be/LY8v7UNe2Yw)

![LittleVanguard](docs/images/vanguard.png) ![LittleSorcery](docs/images/sorcery.png) ![サンプルゲーム Star Steps](docs/images/stars.png) ![標準の画面部品のサンプル](docs/images/gui.png) ![描画のサンプル](docs/images/drawing.png)

## 特徴

- **すべて Rust。** Core もサービスもアプリも `no_std` です。C の実行環境はいりません。
- **ネイティブアプリ。** プログラムは小さな機械語のファイル（XAP）です。インタプリタを通さず、CPU で直接動きます。
- **部品に分かれた機器サービス。** ドライバーやサービスは独立したモジュール（XSV）で、版のある小さな ABI でつながります。
- **自作のアプリとゲーム。** 標準アプリ 7 本、メガデモ OVERDRIVE、全 3 面のシューティング LittleVanguard、アクション RPG の LittleSorcery、小さなサンプルゲーム。どれもソース付きです。ほかのゲームは別のパッケージで、今回の公開には入っていません。
- **リアルタイムの絵と音。** 320×320 のカラー画面、16 kHz ステレオの PCM。
- **多言語の入力。** かな漢字変換、ベトナム語 Telex、英語。画面の表示も 3 つの言語に対応します。
- **プログラムは SD カードに。** `/bin` にファイルを置けば、ホーム画面に並びます。**プログラムを入れ替えるのに、Flash を書き直す必要はありません。**
- **作る人のための SDK。** 100 行ほどのサンプル、PC で動くシミュレーター、[AI コーディングエージェント向けの手引き](AGENTS.md)。

## 今の状態

版は **0.2.0**。対象は RP2350（Pico 2、Flash 4 MiB）の PicoCalc です。実機で測ったことと、CPU の
モデルで見ただけのことは、[試験の結果]で分けて書いています。使う前に
[既知の制限]を読んでください。いちばん大切なのは次の点です。

> **保存している間は、電源を切らないでください。SD カードも抜かないでください。**
> ファイルは注意深く書きますが、電源が切れた時にデータが残ることは保証しません。
> 大事なファイルは、写しを取っておいてください。

LittleDOʳS は楽しむために作った物です。医療、安全、産業の用途には向きません。無保証です。

## 入れ方

既存環境の更新には [0.2.0 リリース](https://github.com/siska-tech/LittleDOrS/releases/tag/v0.2.0)の AUTO を入手し、[Core 更新手順](docs/releases/0.2.0/README.md)に従ってください。
PRODUCT 固定版は別配布の Compatibility / Recovery です。
初回セットアップには [0.1.2 リリース](https://github.com/siska-tech/LittleDOrS/releases/tag/v0.1.2)と[導入の手順]を使用し、その後 Core を更新します。
キーの一覧は[使い方]にあります。

## プログラムを作る

```sh
cd sdk/examples
cargo run -p littledors-example-sim -- stars 300 space 500 shot   # PC で動かす
./build.sh stars                                                 # 実機用のファイルを作る
```

はじめに [SDK の手引き]（英語）を読んでください。`sdk/examples` に、描画、入力、音、保存、
標準の画面部品、ゲームのひな形、小さなゲームのサンプルがあります。

## ライセンス

Copyright 2026 Siska Tech Lab. LittleDOʳS は [Apache License 2.0](LICENSE) です。ほかの人の作品（フォント、クレート、ドライバー）は
[THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES.md) にあります。SD カードの日本語辞書は別のファイルで、
CC BY-SA 4.0 です。

PicoCalc は ClockworkPi、Raspberry Pi Pico は Raspberry Pi Ltd.、P/ECE は AQUAPLUS の製品です。
このプロジェクトは、これらの会社と関係ありません。
