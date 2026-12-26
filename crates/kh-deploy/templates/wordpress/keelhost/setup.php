<?php
/*
 * Sets the site up before the web server starts, with what the owner typed
 * in the panel. A site that is set up is left alone.
 */

function fail( string $why ): never {
	fwrite( STDERR, "keelhost: $why\n" );
	exit( 1 );
}

// The database may start at the same moment, for example after a reboot.
function wait_for_database(): void {
	mysqli_report( MYSQLI_REPORT_OFF );
	$host = getenv( 'WORDPRESS_DB_HOST' );
	if ( ! $host ) {
		fail( 'this site has no MariaDB database; create one in the Database tab and deploy again' );
	}
	list( $host, $port ) = explode( ':', $host . ':3306' );
	$login               = array( getenv( 'WORDPRESS_DB_USER' ), getenv( 'WORDPRESS_DB_PASSWORD' ), getenv( 'WORDPRESS_DB_NAME' ) );
	for ( $i = 0; $i < 30; $i++ ) {
		$db = mysqli_init();
		if ( @$db->real_connect( $host, ...array( ...$login, (int) $port ) ) ) {
			$db->close();
			return;
		}
		sleep( 1 );
	}
	fail( 'the database does not answer: ' . mysqli_connect_error() );
}

wait_for_database();
define( 'WP_INSTALLING', true );
$_SERVER['HTTP_HOST'] ??= 'localhost';
require '/var/www/html/wp-load.php';
require_once ABSPATH . 'wp-admin/includes/upgrade.php';
if ( is_blog_installed() ) {
	exit( 0 );
}

$site = array();
foreach ( array( 'SITE_URL', 'SITE_TITLE', 'ADMIN_USER', 'ADMIN_EMAIL', 'ADMIN_PASSWORD' ) as $name ) {
	$value = getenv( "KEELHOST_$name" );
	if ( false === $value || '' === $value ) {
		fail( "the database has no WordPress site yet and KEELHOST_$name is not set; see the WordPress runbook" );
	}
	$site[ $name ] = $value;
}

defined( 'WP_SITEURL' ) || define( 'WP_SITEURL', $site['SITE_URL'] );
// There is no mail server here, and the owner knows about the new site.
add_filter( 'pre_wp_mail', '__return_true' );
// It would test the address it is about to get.
add_filter( 'pre_http_request', static fn() => new WP_Error( 'keelhost', 'not during setup' ), 1 );
// Passwords are hashed with slashes, the way the login form delivers them.
wp_install( $site['SITE_TITLE'], $site['ADMIN_USER'], $site['ADMIN_EMAIL'], true, '', wp_slash( $site['ADMIN_PASSWORD'] ) );

// Readable addresses work: the image brings the .htaccess for them.
global $wp_rewrite;
$wp_rewrite->set_permalink_structure( '/%year%/%monthnum%/%day%/%postname%/' );
$wp_rewrite->flush_rules( false );
if ( ! is_blog_installed() ) {
	fail( 'WordPress could not be set up' );
}
echo "keelhost: the site is set up\n";
