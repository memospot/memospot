appmenu = &Anwendung
appmenu-browse-data-directory = Datenverzeichnis… durchsuchen
appmenu-browse-downloads-directory = Downloads-Verzeichnis… durchsuchen
appmenu-check-for-updates = Suche nach Aktualisierungen…
appmenu-open-in-browser = Im Browser… &öffnen
appmenu-quit = &Beenden
appmenu-settings = &Einstellungen
dialog-generic-error = Fehler
dialog-generic-info = Informationen
dialog-update-check-failed =
    Fehler beim Suchen nach Aktualisierungen:
    
    { $error }
dialog-update-failed-title = Auto-Update fehlgeschlagen
dialog-update-manually-prompt =
    Fehler beim automatischen Update auf Version { $version }:
    
    { $error }
    
    Möchten Sie manuell aktualisieren?
dialog-update-message =
    Version { $version } steht zum Download zur Verfügung.
    
    Möchten Sie sie herunterladen?
dialog-update-no-update = Kein Update verfügbar.
dialog-update-title = Update verfügbar
error-config-write-error =
    Fehler beim Schreiben der Konfigurationsdatei:
    
    { $error }
error-failed-to-install-webview =
    WebView konnte nicht installiert werden:
    
    { $error }
    
    Bitte manuell installieren.
error-invalid-server-url =
    Ungültige Remote-Server-URL:
    { $url }
    
    URL muss mit "http" beginnen.
    Überprüfen Sie die Einstellungen.
helpmenu = &Hilfe
helpmenu-documentation = &Dokumentation
helpmenu-memos-documentation = Memos Dokumentation
helpmenu-memos-release-notes = Memos Versionshinweise
helpmenu-memos-version = Memos Version
helpmenu-memospot-version = &Memospot-Version
helpmenu-release-notes = &Versionshinweise
helpmenu-report-issue = Ein Problem &melden…
panic-backup-directory-is-a-file =
    Sicherungsverzeichnis existiert als Datei!
    { $dir }
panic-backup-directory-is-not-writable =
    Backup-Verzeichnis ist nicht beschreibbar!
    { $dir }
    { $error }
panic-config-error =
    Bitte korrigieren Sie die Konfigurationsdatei
    manuell und starten Sie die Anwendung neu.
panic-config-is-not-a-file =
    Der angegebene Konfigurationspfad ist ein Verzeichnis.
    Es muss eine Datei sein!
    { $path }
panic-config-is-not-writable =
    Konfigurationsdatei ist nicht beschreibbar!
    { $file }
    { $error }
panic-config-parse-error = Schwerer Fehler beim Parsen der Konfigurationsdatei
panic-config-unable-to-backup = Sicherung der aktuellen Konfigurationsdatei fehlgeschlagen
panic-config-unable-to-create = Konfigurationsdatei kann nicht erstellt werden
panic-config-unable-to-reset = Kann die Konfigurationsdatei nicht zurücksetzen
panic-data-directory-is-a-file =
    Datenverzeichnis existiert als Datei!
    { $dir }
panic-data-directory-is-not-writable =
    Datenverzeichnis ist nicht beschreibbar!
    { $dir }
    { $error }
panic-database-file-is-not-writable =
    Datenbankdatei ist nicht beschreibbar!
    { $file }
    { $error }
panic-failed-to-close-database-connection = Datenbankverbindung konnte nicht geschlossen werden
panic-failed-to-connect-to-database = Verbindung zur Datenbank fehlgeschlagen
panic-failed-to-create-data-directory =
    Datenverzeichnis konnte nicht erstellt werden!
    { $dir }
panic-failed-to-run-database-migrations =
    Fehler beim Ausführen von Datenbankmigrationen:
    { $error }
panic-failed-to-spawn-memos = Fehler beim Spawnen von Memos
panic-log-config-reset-error =
    Fehler beim Zurücksetzen der Protokollkonfigurationsdatei:
    { $file }
    Bitte löschen und die Anwendung neu starten.
panic-log-config-write-error =
    Fehler beim Schreiben der Protokollkonfigurationsdatei:
    { $file }
panic-orphaned-server-unterminable = Ein Memos-Server aus einem vorherigen Start läuft noch und konnte nicht beendet werden!
    Port: { $port }
    PID: { $pid }
    Ausführbare Datei: { $executable }
    Konfiguration: { $config }

    Beenden Sie diesen Prozess manuell und starten Sie Memospot neu.
    Der Start eines zweiten Servers mit derselben Datenbank wurde verhindert.
panic-portpicker-error = Konnte keinen freien Port für Memos finden!
panic-unable-to-create-backup-directory =
    Sicherungsverzeichnis kann nicht erstellt werden!
    { $dir }
panic-unable-to-find-memos-binary = Memos Server binär nicht gefunden!
panic-unable-to-resolve-custom-binary-path =
    Fehler beim Auflösen des benutzerdefinierten Memos-Binärpfads!
    { $path }

    Stellen Sie sicher, dass der Pfad als Datei existiert, oder entfernen Sie die
    Einstellung `memos.binary_path`, um die Standardsuche nach Binärdateien zu verwenden.
panic-unable-to-resolve-custom-data-directory =
    Fehler beim Auflösen des benutzerdefinierten Memos-Datenverzeichniss!
    { $dir }
    
    Stellen Sie sicher, dass der Pfad als Verzeichnis existiert, oder entfernen Sie die
    Einstellung `memos.data` um den Standard-Datenpfad zu verwenden.
prompt-config-error-message =
    Fehler beim Parsen der Konfigurationsdatei:
    
    { $error }
    
    Zurücksetzen der Konfigurationsdatei?
    (Ein Backup wird erstellt.)
prompt-config-error-title = Konfigurationsfehler
prompt-install-webview-message =
    Eine WebView ist *erforderlich*, damit diese Anwendung funktioniert,
    und sie ist auf diesem System nicht verfügbar!
    
    Möchten Sie sie installieren?
prompt-install-webview-title = WebView-Fehler
viewmenu = &Ansicht
viewmenu-developer-tools = &Entwicklerwerkzeuge
viewmenu-new-window = &Neues Fenster
viewmenu-refresh = &Aktualisieren
viewmenu-reload-view = Re&load
viewmenu-reset-zoom = &Zoom zurücksetzen
viewmenu-toggle-menu-bar = &Menüleiste umschalten
viewmenu-zoom-in = Zoom &rein
viewmenu-zoom-out = Zoom &raus
warn-failed-to-backup-database =
    Sicherung der Datenbank fehlgeschlagen:
    
    { $error }
warn-unmanaged-memos-responder = Auf dem vorherigen Port läuft bereits ein Memos-Server!
    Vorheriger Port: { $prev_port }
    Neuer Port: { $new_port }

    Memospot wird den neuen Port verwenden.
    Wenn der andere Server dieselbe Datenbank nutzt, beenden Sie ihn; aktualisieren Sie andernfalls alle Clients, die an den alten Port gebunden sind.
windowmenu = &Fenster
