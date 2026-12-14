appmenu = &Aplicação
appmenu-browse-data-directory = &Explorar diretório de dados…
appmenu-browse-downloads-directory = &Explorar diretório de downloads…
appmenu-check-for-updates = &Verificar atualizações…
appmenu-open-in-browser = Abrir no &navegador…
appmenu-quit = &Sair
appmenu-settings = &Configurações
dialog-generic-error = Erro
dialog-generic-info = Informação
dialog-update-check-failed =
    Falha ao verificar atualizações:
    
    { $error }
dialog-update-failed-title = Auto-atualização falhou
dialog-update-manually-prompt =
    Falha ao atualizar automaticamente para a versão { $version }:
    
    { $error }
    
    Gostaria de atualizar manualmente?
dialog-update-message =
    A versão { $version } está disponível para download.
    
    Deseja baixá-la?
dialog-update-no-update = Nenhuma atualização disponível.
dialog-update-title = Atualização disponível
error-config-write-error =
    Falha ao gravar o arquivo de configuração:
    
    { $error }
error-failed-to-install-webview =
    Falha ao instalar o WebView:
    
    { $error }
    
    Por favor, instale-o manualmente.
error-invalid-server-url =
    URL do servidor inválida:
    { $url }
    
    A URL deve iniciar com "http".
    Verifique as configurações.
helpmenu = A&juda
helpmenu-documentation = &Documentação
helpmenu-memos-documentation = Documentação do Memos
helpmenu-memos-release-notes = Notas de lançamento do Memos
helpmenu-memos-version = &Versão do Memos
helpmenu-memospot-version = &Versão do Memospot
helpmenu-release-notes = &Notas de lançamento
helpmenu-report-issue = &Reportar um problema…
panic-backup-directory-is-a-file =
    O diretório de backup existe como um arquivo!
    { $dir }
panic-backup-directory-is-not-writable =
    O diretório de backup não é gravável!
    { $dir }
    { $error }
panic-config-error =
    Por favor, corrija o arquivo de configuração
    manualmente e reinicie o aplicativo.
panic-config-is-not-a-file =
    O caminho fornecido para a configuração é um diretório.
    Deve ser um arquivo!
    { $path }
panic-config-is-not-writable =
    O arquivo de configuração não é gravável!
    { $file }
    { $error }
panic-config-parse-error = Erro fatal ao ler o arquivo de configuração
panic-config-unable-to-backup = Falha ao fazer backup do arquivo de configuração atual
panic-config-unable-to-create = Não foi possível criar o arquivo de configuração
panic-config-unable-to-reset = Não foi possível redefinir o arquivo de configuração
panic-data-directory-is-a-file =
    O diretório de dados existe como um arquivo!
    { $dir }
panic-data-directory-is-not-writable =
    O diretório de dados não é gravável!
    { $dir }
    { $error }
panic-database-file-is-not-writable =
    O arquivo de banco de dados não é gravável!
    { $file }
    { $error }
panic-failed-to-close-database-connection = Falha ao fechar a conexão com o banco de dados
panic-failed-to-connect-to-database = Falha ao conectar ao banco de dados
panic-failed-to-create-data-directory =
    Não foi possível criar o diretório de dados!
    { $dir }
panic-failed-to-run-database-migrations =
    Falha ao executar migrações do banco de dados:
    { $error }
panic-failed-to-spawn-memos = Não foi possível iniciar o Memos
panic-log-config-reset-error =
    Falha ao redefinir o arquivo de configuração de log:
    { $file }
    Por favor, exclua este arquivo e reinicie o aplicativo.
panic-log-config-write-error =
    Falha ao gravar o arquivo de configuração de log:
    { $file }
panic-orphaned-server-unterminable = Um servidor Memos de uma execução anterior ainda está em execução e não pôde ser encerrado!
    Porta: { $port }
    PID: { $pid }
    Executável: { $executable }
    Configuração: { $config }

    Encerre esse processo manualmente e reinicie o Memospot.
    A inicialização de um segundo servidor no mesmo banco de dados foi impedida.
panic-portpicker-error = Falha ao encontrar uma porta livre para o Memos escutar!
panic-unable-to-create-backup-directory =
    Não foi possível criar o diretório de backup!
    { $dir }
panic-unable-to-find-memos-binary = Não foi possível encontrar o binário do servidor do Memos!
panic-unable-to-resolve-custom-binary-path =
    Falha ao resolver o caminho do binário personalizado do Memos!
    { $path }

    Certifique-se de que o caminho exista como um arquivo,
    ou remova o ajuste `memos.binary_path` para usar a busca padrão de binários.
panic-unable-to-resolve-custom-data-directory =
    Falha ao resolver o diretório de dados do Memos!
    { $dir }
    
    Certifique-se de que o caminho exista como um diretório,
    ou remova o ajuste `memos.data` para usar o diretório padrão.
prompt-config-error-message =
    Erro ao ler o arquivo de configuração:
    
    { $error }
    
    Redefinir o arquivo de configuração?
    (Será criado um backup.)
prompt-config-error-title = Erro na configuração
prompt-install-webview-message =
    O WebView é *obrigatório* para o funcionamento deste
    aplicativo e não está disponível no seu sistema!
    
    Deseja instalá-lo?
prompt-install-webview-title = Erro no WebView
viewmenu = &Exibição
viewmenu-developer-tools = &Ferramentas do desenvolvedor…
viewmenu-new-window = &Nova Janela
viewmenu-refresh = &Atualizar
viewmenu-reload-view = &Recarregar
viewmenu-reset-zoom = &Redefinir zoom
viewmenu-toggle-menu-bar = &Esconder barra de menu
viewmenu-zoom-in = &Aumentar zoom
viewmenu-zoom-out = &Diminuir zoom
warn-failed-to-backup-database =
    Falha ao fazer backup do banco de dados:
    
    { $error }
warn-unmanaged-memos-responder = Já há um servidor Memos em execução na porta anterior!
    Porta anterior: { $prev_port }
    Porta nova: { $new_port }

    O Memospot usará a porta nova.
    Se o outro servidor compartilha este banco de dados, pare-o; caso contrário, atualize os clientes fixados na porta antiga.
windowmenu = Jane&la
