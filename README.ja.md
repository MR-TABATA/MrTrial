# MrTrial

[English](README.md)

**GitHub のリポジトリを、入れる前に調べて、使い捨てのコンテナで試す。**

MrTrial は、小さな macOS アプリ（と CLI）です。リポジトリの README や設定ファイルを読み、「何ができるか」「怪しくないか」を Claude に評価させ、入れ方のコマンドを、自分の Mac ではなく [Apple Container](https://github.com/apple/container) の中で試せます。

窓・CLI のメッセージ・AI の評価は、Mac の言語が日本語なら日本語、ほかは英語です（`MRTRIAL_LANG=ja|en` で切り替え）。

## できること

1. リポジトリの URL を**集める**。GitHub を検索して、結果から足すこともできます。
2. README・設定ファイル・インストールのスクリプト・ライセンスを、GitHub API で**取得する**。何も実行しません。
3. Claude で**評価する**: 何ができるか、始めるのに要るもの、動く場所、入れ方の候補、気になる点。引用は、取得したファイルと照合します。
4. 許可された入れ方を、コンテナで**試す**。実行するコマンドの全文を、端末で承認してから動きます。終わったら、コンテナは消します。
5. インストールのあと、コンテナの中で**見本のファイルを処理させて**、できたものを確かめる（対象は[下](#見本データで動かす)）。

README を窓で読んで、Mac の言語に翻訳することもできます。

## 必要なもの

- Apple silicon の Mac と、**macOS 26 以降**
- [Apple Container](https://github.com/apple/container/releases)（`container system start` で起動。4 の「試す」だけに必要）。外向きの通信の制御は **1.8.0** で作って確かめました。それより古い版は、確かめていません
- [Claude Code](https://claude.com/claude-code) の CLI（`claude`）と、Anthropic の API キー
- ビルドには、Rust と、Xcode の Swift

確認した版: macOS 27.2、Claude Code 2.1.346、Swift 6.4.2、Apple Container 1.8.0（外向きの通信の制御は、実機では `pip` だけ確認済み）または 1.4.1（それ以外）。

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
mrtrial run <品目ID> --pick <番号> --sample    # 入れたあと、見本のファイルを処理する
mrtrial run <品目ID> --pick <番号> --allow pip  # 指定した道具（uvx・pip・npm・github）の宛先を、その実行の間だけ開ける
mrtrial report                                # Markdown のレポート
```

## 見本データで動かす

「入る」だけでなく「使える」かを見るための機能です。MrTrial に入っている小さな見本（テキスト・CSV・PNG・PDF）を、README の使用例の入力と差し替えて、コンテナの中で実行します。

- 対象は、今のところ、**pip で入れる Python の CLI で、ファイルを 1 つ受け取るもの**です。
- **見本の実行には、pip の指定が要ります**（窓の「pip」ボタン、またはコマンドの `--allow pip`。「信じる前に」を見てください）。指定しないと、コンテナの外向きの通信がすべて閉じられているので、インストールの段階で失敗します。
- README の使用例が必要です。API キーや GPU が要るもの、手元の台本（`python convert.py`）を使う例、シェルが要る例は、「試せない」と理由を出します。
- コンテナに渡すのは、見本のファイル（読み取り専用）と、出力用のフォルダだけです。自分のファイルは渡せません。
- できたかどうかは、MrTrial は判定しません。できたファイルを開いて、自分で確かめてください。
- できたファイルは、コンテナを消したあとに `~/.mrtrial/sample-runs/<番号>/results/` へ写します。写すのは txt・md・json・csv・png・jpg・jpeg・gif・pdf の普通のファイルだけです（100 件・1 件 20MB まで）。
- 前に評価した品目は、もう一度評価すると、使用例が調べられます。

## 信じる前に

- **コンテナの外向きの通信は、指定したもの以外はすべて閉じられます**（実行ごとに、外へ出られない専用のネットワークに置きます）。何も指定しなければ、インストールは失敗します。自分のファイル・環境変数・秘密は渡しません。ただし、この Mac が全部の口で待ち受けているサービス（AirPlay など）には、コンテナから届くことがあります。
- **`--allow` は、名前を指定した道具の宛先だけを、その実行の間だけ開けます**。`uvx` と `pip` は `pypi.org` と `files.pythonhosted.org`、`npm` は `registry.npmjs.org`、`github` は `github.com` と `codeload.github.com` です。名前の完全一致で、443 番だけです。この Mac の中継を通り、許可・拒否のすべてを記録します。ほかに開けるボタンは無い（たとえば、イメージのレジストリ）ので、それらは閉じたままです。開けるホストは、承認の画面に、答える前に出ます。
- **開けたホストへは、中身が何でも届きます。中継が見るのはホスト名だけで、中身は見ません。** 開けたホストは、丸ごと信用することになります。コンテナの中のプログラムは、そこから取ってこられるのと同じだけ自由に、そこへ送れます。見本の実行では、開けるのはインストールの間だけで、プログラムを動かす間は閉じます。ただし、動かす段のコマンドそのものが `uvx`（取得と実行が 1 回の操作）のときだけ、`pypi.org` と `files.pythonhosted.org` を開けたままにします。「uvx」を指定しただけでは、何も開けたままにしません。
- **見本の実行でできたファイルは、調べている側のプログラムが作ったものです。** 開くときは、知らないところから来たファイルと同じように扱ってください。
- **評価は間違えることがあります。** リポジトリには、AI を誤らせる文章を書けます。結果は読むための手がかりと考え、承認の前に、コマンドを自分の目で確かめてください。
- 読むのは一部のファイルだけです（12 件まで、大きさの上限あり）。プログラム本体は調べません。
- コンテナで試せるのは、Python・Node.js・uv・Docker 系の入れ方です。API キーや外部のサービスが要るものは、たいてい、最後まで確かめられません。

## Docker のコマンド

`docker run`・`pull`・`build` と `docker compose up`・`pull`・`build`・`run` は、その実行のために作る Apple Container の VM の**中**の Docker で動かします。Mac に Docker は要りません。

- Docker を起動するため、VM の中の権限は広げます。Mac のフォルダや Docker のソケットは渡しません。
- `build` と `compose` は、先にリポジトリを VM の中へ clone します。そのため **GitHub** の指定が要ります。`.env` の作成などの準備はしません。
- **イメージのレジストリを開けるボタンは無い**ので、今の版では、VM の中からのイメージの取得は閉じられます（「信じる前に」を見てください）。
- `docker:dind` のイメージは Mac に残ります。VM の中のイメージは VM と一緒に消えます。

## 外へ送るもの

| いつ | どこへ | 何を |
|---|---|---|
| 取得・検索 | `api.github.com`（未認証・回数の制限あり） | リポジトリ名、検索の言葉 |
| 評価・翻訳（頼んだときだけ） | Claude（`claude` 経由） | 取得したファイルの本文、または README |
| README の表示 | GitHub の画像。ほかの場所の画像は、押したときだけ | 画像の読み込み |
| 「Web の評判」 | ブラウザで Google | リポジトリ名と持ち主の名前 |
| コンテナで試す | イメージの配布元（イメージの取得。Mac から）。コンテナの中からは、指定した道具の宛先だけ（この Mac の中継を通り、すべての要求を記録します） | コンテナの中のプログラムが、その宛先へ送るもの |

評価と翻訳の料金は、登録した Anthropic の API キーにかかります。

## データの置き場

`~/.mrtrial/`（記録は `try.db`）。フォルダを消せば、記録も消えます。見本の実行の入力と結果は `sample-runs/` にあります。コンテナのイメージは残るので、`container image rm` で消してください。

## ライセンス

[MIT](LICENSE)
