appmenu = &Aplicación
appmenu-browse-data-directory = &Explorar directorio de datos…
appmenu-browse-downloads-directory = &Explorar directorio de descargas…
appmenu-check-for-updates = &Buscar actualizaciones…
appmenu-open-in-browser = &Abrir en navegador…
appmenu-quit = &Salir
appmenu-settings = &Configuración
dialog-generic-error = Error
dialog-generic-info = Información
dialog-update-check-failed = Error al buscar actualizaciones:

    { $error }
dialog-update-failed-title = Error de actualización automática
dialog-update-manually-prompt = Error al actualizar automáticamente a la versión { $version }:

    { $error }

    ¿Desea actualizar manualmente?
dialog-update-message = La versión { $version } está disponible para descargar.

    ¿Desea descargarla?
dialog-update-no-update = No hay actualización disponible.
dialog-update-title = Actualización disponible
error-config-write-error = Error al escribir el archivo de configuración:

    { $error }
error-failed-to-install-webview = Error al instalar WebView:

    { $error }

    Por favor, instálelo manualmente.
error-invalid-server-url = URL del servidor remoto no válida:
    { $url }

    La URL debe comenzar con "http".
    Revise la configuración.
helpmenu = &Ayuda
helpmenu-documentation = &Documentación
helpmenu-memos-documentation = Documentación de Memos
helpmenu-memos-release-notes = Notas de la versión de Memos
helpmenu-memos-version = Versión de Memos
helpmenu-memospot-version = &Versión de Memospot
helpmenu-release-notes = &Notas de la versión
helpmenu-report-issue = &Reportar un problema…
panic-backup-directory-is-a-file = ¡El directorio de respaldo existe como archivo!
    { $dir }
panic-backup-directory-is-not-writable = ¡El directorio de respaldo no tiene permisos de escritura!
    { $dir }
    { $error }
panic-config-error = Por favor, corrija el archivo de configuración
    y reinicie la aplicación.
panic-config-is-not-a-file = La ruta de configuración proporcionada es un directorio.
    ¡Debe ser un archivo!
    { $path }
panic-config-is-not-writable = ¡El archivo de configuración no tiene permisos de escritura!
    { $file }
    { $error }
panic-config-parse-error = Error fatal al analizar el archivo de configuración
panic-config-unable-to-backup = Error al respaldar el archivo de configuración actual
panic-config-unable-to-create = No se pudo crear el archivo de configuración
panic-config-unable-to-reset = No se pudo restablecer el archivo de configuración
panic-data-directory-is-a-file = ¡El directorio de datos existe como archivo!
    { $dir }
panic-data-directory-is-not-writable = ¡El directorio de datos no tiene permisos de escritura!
    { $dir }
    { $error }
panic-database-file-is-not-writable = ¡El archivo de base de datos no tiene permisos de escritura!
    { $file }
    { $error }
panic-failed-to-close-database-connection = Error al cerrar la conexión de base de datos
panic-failed-to-connect-to-database = Error al conectar a la base de datos
panic-failed-to-create-data-directory = ¡Error al crear el directorio de datos!
    { $dir }
panic-failed-to-run-database-migrations = Error al ejecutar las migraciones de base de datos:
    { $error }
panic-failed-to-spawn-memos = Error al iniciar Memos
panic-log-config-reset-error = Error al restablecer el archivo de configuración de registros:
    { $file }
    Por favor, elimínelo y reinicie la aplicación.
panic-log-config-write-error = Error al escribir el archivo de configuración de registros:
    { $file }
panic-orphaned-server-unterminable = ¡Un servidor Memos de una ejecución anterior sigue en ejecución y no se pudo detener!
    Puerto: { $port }
    PID: { $pid }
    Ejecutable: { $executable }
    Configuración: { $config }

    Detenga ese proceso manualmente y reinicie Memospot.
    Se impidió iniciar un segundo servidor en la misma base de datos.
panic-portpicker-error = ¡No se pudo encontrar un puerto libre para vincular Memos!
panic-unable-to-create-backup-directory = ¡No se pudo crear el directorio de respaldo!
    { $dir }
panic-unable-to-find-memos-binary = ¡No se pudo encontrar el binario del servidor Memos!
panic-unable-to-resolve-custom-binary-path = ¡Error al resolver la ruta del binario personalizado de Memos!
    { $path }

    Asegúrese de que la ruta exista como un archivo, o elimine la
    configuración `memos.binary_path` para usar la búsqueda predeterminada de binarios.
panic-unable-to-resolve-custom-data-directory = ¡Error al resolver el directorio de datos personalizado de Memos!
    { $dir }

    Asegúrese de que la ruta exista como directorio, o elimine la
    configuración `memos.data` para usar la ruta de datos predeterminada.
prompt-config-error-message = Error al analizar el archivo de configuración:

    { $error }

    ¿Restablecer el archivo de configuración?
    (Se creará una copia de seguridad.)
prompt-config-error-title = Error de configuración
prompt-install-webview-message = Se *requiere* un WebView para que esta aplicación
    funcione y no está disponible en este sistema.

    ¿Desea instalarlo?
prompt-install-webview-title = Error de WebView
viewmenu = &Ver
viewmenu-developer-tools = &Herramientas de desarrollo
viewmenu-new-window = &Nueva ventana
viewmenu-refresh = &Actualizar
viewmenu-reload-view = Rec&argar
viewmenu-reset-zoom = Restablecer &zoom
viewmenu-toggle-menu-bar = &Alternar barra de menú
viewmenu-zoom-in = &Acercar
viewmenu-zoom-out = A&lejar
warn-failed-to-backup-database = Error al respaldar la base de datos:

    { $error }
warn-unmanaged-memos-responder = ¡Ya hay un servidor Memos en ejecución en el puerto anterior!
    Puerto anterior: { $prev_port }
    Puerto nuevo: { $new_port }

    Memospot usará el puerto nuevo.
    Si el otro servidor comparte esta base de datos, deténgalo; de lo contrario, actualice los clientes fijados al puerto anterior.
windowmenu = &Ventana
