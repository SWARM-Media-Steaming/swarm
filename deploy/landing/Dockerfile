FROM caddy:2-alpine

COPY deploy/landing/Caddyfile /etc/caddy/Caddyfile
COPY deploy/landing/site/ /srv/
COPY apps/server/ui/badge.png /srv/assets/badge.png
COPY clients/tv-android/app/src/main/res/drawable/swarm_hero_portrait.png /srv/assets/hero.png

EXPOSE 8080/tcp
