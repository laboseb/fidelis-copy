# Historique des versions

## 1.2.0 (21/12/2026), ergonomie

- Titres des cartes plus grands et en gras ; SOURCES et DESTINATION en turquoise.
- Destination sur toute la largeur de la carte, boutons « Parcourir » et « Serveur… » en dessous.
- « Parcourir » ouvre l'explorateur sur le dossier déjà saisi ; s'il est introuvable, une fenêtre le signale et propose le disque C:.
- Sources : repère visuel dossier (turquoise, « avec tout son contenu ») ou fichier (orange, avec sa taille).
- Utilisation du processeur : bouton vert pour Discret, orange pour Équilibré, rouge pour Maximal.
- Messages d'erreur et demandes en bas à droite : rouges, précédés de ⚠ et clignotants.
- Aide : logo Slint réduit et discret à droite de « À propos ».

## 1.1.0 (20/12/2026), destinations distantes

- Nouveau : copie vers un serveur. SFTP (NAS Synology ou QNAP, serveur Linux), WebDAV sur HTTPS (Infomaniak kDrive, Nextcloud, Synology WebDAV Server), FTPS et FTP non chiffré (signalé en rouge).
- Paramètres › Connexions : créer, tester, modifier, supprimer. Le mot de passe va dans le Gestionnaire d'identification de Windows, jamais dans les fichiers, journaux ou rapports. Clé SSH du serveur et certificat auto-signé mémorisés à la première connexion (« Faire confiance à ce serveur »), connexion refusée s'ils changent.
- Bouton « Serveur… » à côté de Destination : choix de la connexion et du dossier distant, création de dossier. Destination notée `distant://<connexion>/<dossier>`.
- Tous les modes vers un serveur : Différentielle (taille et date), Synchroniser (suppression distante des fichiers retirés de la source), Déplacer, Simulation, arrêt d'urgence avec effacement, revérification depuis l'historique.
- Vérification : empreinte SHA-256 calculée par le serveur en SFTP quand le compte peut exécuter des commandes, sinon fichier retéléchargé et recalculé. Envoi sous nom provisoire `.fidelis-tmp`, puis renommage. Reconnexion automatique sur coupure.
- Ligne de commande : `--to "distant://NAS Synology/Photos"` et `fidelisc connexions`.
- Correction importante (présente depuis la 1.0.0) : « + Fichiers », « + Dossier » et « Parcourir » pouvaient figer l'application sous Windows. La boîte « Ouvrir » tourne maintenant dans un thread à part, rattachée à la fenêtre principale. La compilation GitHub vérifie automatiquement sous Windows que l'interface reste active pendant chaque boîte.
- Durées de moins de 10 secondes affichées au dixième (« 7,9 s » au lieu de « 8 s » ou « 0 s »).
- Manuel : nouveau chapitre 8 « Copier vers un NAS, un cloud ou un serveur », exemple pas à pas Synology, réglages kDrive et Nextcloud, dépannage.

## 1.0.0 (20/12/2026), seconde série de correctifs

- Historique : colonnes à largeur fixe et chiffres alignés à droite, plus d'effet « zigzag ».
- Planification entièrement pilotée depuis Fidelis Copy : éditeur intégré (chaque jour, certains jours de la semaine, chaque mois, heure), activation ou désactivation, « Tester maintenant », suppression. Fidelis Copy écrit la définition complète de la tâche (XML) pour le Planificateur de tâches Windows, relit Windows après chaque action et signale tout écart (« Réparer… »). Une exécution manquée (PC éteint) est rattrapée au démarrage suivant.
- Correction : la revérification d'une copie où tout était déjà identique affichait « 0 fichiers conformes ». Ces fichiers sont maintenant comparés à l'original actuel.
- Correction : deux exécutions lancées dans la même seconde partageaient le même dossier de journal.
- Les quatre cartes (Débit, Durée, Fichiers, Erreurs) ont la même largeur.
- Progression : deux barres parallèles, verte pour la copie et orange pour la vérification, pleines toutes les deux à la fin d'une copie fidèle. En simulation, « Analyse » remplace « Copie » et la vérification reste vide.
- Une infobulle ne reste plus affichée quand son bouton disparaît (Pause → Lancer).

## 1.0.0 (20/12/2026), correctifs après le premier test Windows

- **Correction majeure** : la vérification sans cache échouait avec « Paramètre incorrect (os error 87) » pour tout fichier dont la taille n'est pas un multiple de 4 096 octets. La relecture reste maintenant alignée jusqu'à la fin du fichier.
- Correction : le volume affiché pouvait dépasser le total (« 1,4 Go sur 775,8 Mo ») quand des fichiers étaient en erreur.
- La vérification se fait sur le fichier temporaire, avant le renommage : la destination ne reçoit que des fichiers déjà vérifiés.
- Arrêt d'urgence (bouton rouge) avec trois choix : reprendre, arrêter et conserver, arrêter et effacer la copie partielle (les fichiers préexistants ne sont jamais effacés).
- Bouton bleu clair en mode simulation.
- Durée de la tâche : affichée dans l'interface, inscrite dans le journal, le rapport HTML et l'historique.
- Mode Déplacer : confirmation obligatoire « OUI JE VEUX DEPLACER » (interface) et `--oui-je-veux-deplacer` (ligne de commande).
- Planification : bouton Déplanifier, prochaine exécution affichée, suppression synchronisée avec le Planificateur de tâches Windows, nettoyage à la désinstallation, explication claire du rôle du Planificateur Windows.
- Nombre de copies simultanées calculé pour la machine affiché sous le sélecteur processeur.
- Infobulles sur tous les boutons, modes et options.
- Manuel PDF mis à jour (24 pages).
