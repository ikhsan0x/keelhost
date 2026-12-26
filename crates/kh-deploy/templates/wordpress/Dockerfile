# WordPress from the official image, set up for Keelhost's containers: no
# capabilities, a read-only root and one volume, which holds the site.
FROM docker.io/library/wordpress:php8.4-apache
COPY apache.conf /etc/apache2/conf-enabled/keelhost.conf
COPY ports.conf /etc/apache2/ports.conf
COPY site.conf /etc/apache2/sites-enabled/000-default.conf
COPY php.ini /usr/local/etc/php/conf.d/keelhost.ini
COPY keelhost /usr/local/lib/keelhost
# The only writable places are the volume and /tmp.
ENV APACHE_RUN_DIR=/tmp/apache2 APACHE_LOCK_DIR=/tmp/apache2 APACHE_PID_FILE=/tmp/apache2/apache2.pid
# The image's wp-config.php runs this before WordPress loads.
ENV WORDPRESS_CONFIG_EXTRA="require '/usr/local/lib/keelhost/config.php';"
USER 33:33
EXPOSE 8080
CMD ["/usr/local/lib/keelhost/start"]
