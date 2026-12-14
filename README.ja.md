# MrTrial

[English](README.md)

**GitHub のリポジトリを、入れる前に調べて、使い捨てのコンテナで試す。**

MrTrial は、小さな macOS アプリ（と CLI）です。リポジトリの README や設定ファイルを読み、「何ができるか」「怪しくないか」を Claude に評価させ、入れ方のコマンドを、自分の Mac ではなく [Apple Container](https://github.com/apple/container) の中で試せます。

> **実験段階です。**

窓・CLI のメッセージ・AI の評価は、Mac の言語が日本語なら日本語、ほかは英語です（`MRTRIAL_LANG=ja|en` で切り替え）。

## できること

1. リポジトリの URL を**集める**。GitHub を検索して、結果から足すこともできます。
2. README・設定ファイル・インストールのスクリプト・ライセンスを、GitHub API で**取得する**。何も実行しません。
3. Claude で**評価する**: 何ができるか、始めるのに要るもの、動く場所、入れ方の候補、気になる点。引用は、取得したファイルと照合します。
4. 許可された入れ方を、コンテナで**試す**。実行するコマンドの全文を、端末で承認してから動きます。終わったら、コンテナは消します。

README を窓で読んで、Mac の言語に翻訳することもできます。

## 必要なもの

- Apple silicon の Mac と、**macOS 26 以降**
- [Apple Container](https://github.com/apple/container/releases)（`container system start` で起動。4 の「試す」だけに必要）
- [Claude Code](https://claude.com/claude-code) の CLI（`claude`）と、Anthropic の API キー
- ビルドには、Rust と、Xcode の Swift

確かめたのは、1 台だけです: macOS 27.2、Apple Container 1.4.1、Claude Code 2.1.346、Swift 6.4.2。

## ダウンロード

署名・公証済みの DMG（Apple シリコン用）を [Releases](https://github.com/MR-TABATA/MrTrial/releases) から取得して開き、MrTrial を「アプリケーション」へドラッグします。

## ビルドと起動

```bash
git clone https://github.com/MR-TABATA/MrTrial.git
cd MrTrial
cargo build --release
cd app && swift build -c release && .build/release/MrTrial
```

## API キー

鍵のボタン（または ⌘,）で、キーの登録・更新・削除ができます。保存先は macOS のキーチェーンで、core に渡すのは、評価と翻訳のときだけです。

コマンドラインは、環境変数 `ANTHROPIC_API_KEY` を読みます。

## コマンドで使う

```bash
alias mrtrial="$PWD/target/release/mrtrial"   # リポジトリの直下で実行

mrtrial add https://github.com/owner/repo     # 登録
mrtrial fetch                                 # GitHub から読む
mrtrial eval                                  # Claude を呼ぶ（先に確認）
mrtrial plan                                  # どの入れ方が実行できるか
mrtrial run <品目ID> --pick <番号>             # コンテナで実行（端末で承認）
mrtrial report                                # Markdown のレポート
```

## 信じる前に

- **コンテナの中から、外へは通信できます。** 自分のファイル・環境変数・秘密は渡しませんが、外向きの通信は止めていません。
- **評価は間違えることがあります。** リポジトリには、AI を誤らせる文章を書けます。結果は読むための手がかりと考え、承認の前に、コマンドを自分の目で確かめてください。
- 読むのは一部のファイルだけです（12 件まで、大きさの上限あり）。プログラム本体は調べません。
- コンテナで試せるのは、Python・Node.js・uv・Docker 系の入れ方です。API キーや外部のサービスが要るものは、たいてい、最後まで確かめられません。

## Docker のコマンド

`docker run`・`pull`・`build` と `docker compose up`・`pull`・`build`・`run` は、その実行のために作る Apple Container の VM の**中**の Docker で動かします。Mac に Docker は要りません。

- Docker を起動するため、VM の中の権限は広げます。Mac のフォルダや Docker のソケットは渡しません。
- `build` と `compose` は、先にリポジトリを VM の中へ clone します。`.env` の作成などの準備はしません。
- `docker:dind` のイメージは Mac に残ります。VM の中で取得したイメージは VM と一緒に消えるので、実行のたびに取得し直します。

## 外へ送るもの

| いつ | どこへ | 何を |
|---|---|---|
| 取得・検索 | `api.github.com`（未認証・回数の制限あり） | リポジトリ名、検索の言葉 |
| 評価・翻訳（頼んだときだけ） | Claude（`claude` 経由） | 取得したファイルの本文、または README |
| README の表示 | GitHub の画像。ほかの場所の画像は、押したときだけ | 画像の読み込み |
| 「Web の評判」 | ブラウザで Google | リポジトリ名と持ち主の名前 |
| コンテナで試す | イメージとパッケージの配布元 | 入れ方のコマンドが要求するもの |

評価と翻訳の料金は、登録した Anthropic の API キーにかかります。

## データの置き場

`~/.mrtrial/`（記録は `try.db`）。フォルダを消せば、記録も消えます。コンテナのイメージは残るので、`container image rm` で消してください。

## ライセンス

[MIT](LICENSE)
