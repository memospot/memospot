appmenu = アプリケーション(&A)
appmenu-browse-data-directory = データディレクトリを参照…
appmenu-browse-downloads-directory = ダウンロードディレクトリを参照…
appmenu-check-for-updates = 更新を確認しています…
appmenu-open-in-browser = ブラウザで開く…
appmenu-quit = 終了(&Q)
appmenu-settings = 設定(&S)
dialog-generic-error = エラー
dialog-generic-info = 情報
dialog-update-check-failed =
    アップデートの確認に失敗しました：
    
    { $error }
dialog-update-failed-title = 自動更新に失敗しました
dialog-update-manually-prompt =
    { $version }への自動更新に失敗しました :
    
    { $error }
    
    手動で更新しますか？
dialog-update-message =
    バージョン { $version } がダウンロード可能です。
    
    ダウンロードしますか？
dialog-update-no-update = 利用可能な更新はありません。
dialog-update-title = アップデートがあります
error-config-write-error =
    設定ファイルの書き込みに失敗しました:
    
    { $error }
error-failed-to-install-webview =
    WebViewのインストールに失敗しました:
    
    { $error }
    
    手動でインストールしてください。
error-invalid-server-url =
    無効なリモート サーバー URL:
    { $url }
    
    URL は "http" で始まる必要があります。
    設定を確認してください。
helpmenu = ヘルプ (&H)
helpmenu-documentation = ドキュメント(&D)
helpmenu-memos-documentation = Memos ドキュメント
helpmenu-memos-release-notes = Memos リリースノート
helpmenu-memos-version = メモのバージョン
helpmenu-memospot-version = メモポットのバージョン(&M)
helpmenu-release-notes = リリースノート(&L)
helpmenu-report-issue = 問題を報告する…
panic-backup-directory-is-a-file =
    バックアップディレクトリはファイルとして存在します!
    { $dir }
panic-backup-directory-is-not-writable =
    バックアップディレクトリが書き込み可能ではありません！
    { $dir }
    { $error }
panic-config-error = 設定ファイルを手動で修正して、アプリケーションを再起動してください。
panic-config-is-not-a-file =
    指定された設定パスはディレクトリです。
    ファイルでなければなりません！
    { $path }
panic-config-is-not-writable =
    設定ファイルが書き込み可能ではありません!
    { $file }
    { $error }
panic-config-parse-error = 設定ファイルの解析中に致命的なエラーが発生しました
panic-config-unable-to-backup = 現在の設定ファイルのバックアップに失敗しました
panic-config-unable-to-create = 設定ファイルを作成できません
panic-config-unable-to-reset = 設定ファイルをリセットできません
panic-data-directory-is-a-file =
    データディレクトリはファイルとして存在します!
    { $dir }
panic-data-directory-is-not-writable =
    データディレクトリが書き込み可能ではありません!
    { $dir }
    { $error }
panic-database-file-is-not-writable =
    データベースファイルが書き込み可能ではありません!
    { $file }
    { $error }
panic-failed-to-close-database-connection = データベース接続の終了に失敗しました
panic-failed-to-connect-to-database = データベースに接続できませんでした
panic-failed-to-create-data-directory =
    データディレクトリの作成に失敗しました！
    { $dir }
panic-failed-to-run-database-migrations =
    データベース移行の実行に失敗しました:
    { $error }
panic-failed-to-spawn-memos = メモの生成に失敗しました
panic-log-config-reset-error =
    ログ設定ファイルのリセットに失敗しました:
    { $file }
    削除してアプリケーションを再起動してください。
panic-log-config-write-error =
    ログ設定ファイルの書き込みに失敗しました:
    { $file }
panic-orphaned-server-unterminable = 前回の実行時の Memos サーバーがまだ実行中で、停止できませんでした！
    ポート: { $port }
    PID: { $pid }
    実行ファイル: { $executable }
    設定: { $config }

    そのプロセスを手動で停止してから、Memospot を再起動してください。
    同じデータベースで2つ目のサーバーを起動しないよう防止しました。
panic-portpicker-error = メモをバインドするフリーポートが見つかりませんでした！
panic-unable-to-create-backup-directory =
    バックアップディレクトリを作成できません！
    { $dir }
panic-unable-to-find-memos-binary = メモサーバーのバイナリが見つかりません！
panic-unable-to-resolve-custom-binary-path =
    カスタムメモスバイナリパスの解決に失敗しました！
    { $path }

    パスがファイルとして存在することを確認するか、
    設定の `memos.binary_path` を削除してデフォルトのバイナリ検索を使用します。
panic-unable-to-resolve-custom-data-directory =
    カスタムメモスデータディレクトリの解決に失敗しました！
    { $dir }
    
    パスがディレクトリとして存在することを確認するか、
    設定の `memos.data` を削除してデフォルトのデータパスを使用します。
prompt-config-error-message =
    設定ファイルの解析に失敗しました:
    
    { $error }
    
    設定ファイルをリセットしますか?
    (バックアップが作成されます。)
prompt-config-error-title = 設定エラー
prompt-install-webview-message =
    このアプリケーションを
    動作させるために WebView が必要です。このシステムでは利用できません！
    
    インストールしますか？
prompt-install-webview-title = WebView エラー
viewmenu = 表示(&V)
viewmenu-developer-tools = 開発ツール(&O)
viewmenu-new-window = 新しいウィンドウ(&N)
viewmenu-refresh = リフレッシュ(&R)
viewmenu-reload-view = Re&load
viewmenu-reset-zoom = ズームを&リセット
viewmenu-toggle-menu-bar = メニューバーを非表示(&H)
viewmenu-zoom-in = 拡大(&I)
viewmenu-zoom-out = 縮小(&O)
warn-failed-to-backup-database =
    データベースのバックアップに失敗しました:
    
    { $error }
warn-unmanaged-memos-responder = 前のポートで既に Memos サーバーが実行中です！
    前のポート: { $prev_port }
    新しいポート: { $new_port }

    Memospot は新しいポートを使用します。
    他のサーバーがこのデータベースを共有している場合は停止し、そうでない場合は古いポートに固定されたクライアントを更新してください。
windowmenu = ウィンドウ(&W)
