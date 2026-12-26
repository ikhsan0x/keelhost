<?php
/*
 * Loaded by wp-config.php, before WordPress itself.
 */

// `start` runs it every minute.
defined( 'DISABLE_WP_CRON' ) || define( 'DISABLE_WP_CRON', true );

// For the "Redis Object Cache" plugin, when the app has a Redis.
if ( getenv( 'REDIS_HOST' ) ) {
	defined( 'WP_REDIS_HOST' ) || define( 'WP_REDIS_HOST', getenv( 'REDIS_HOST' ) );
	defined( 'WP_REDIS_PORT' ) || define( 'WP_REDIS_PORT', (int) getenv( 'REDIS_PORT' ) );
	defined( 'WP_REDIS_PASSWORD' ) || define( 'WP_REDIS_PASSWORD', getenv( 'REDIS_PASSWORD' ) );
}

/*
 * WordPress calls its own public address to test itself, for example after
 * it updated a plugin; when that fails, it takes the update back. A
 * container cannot reach its own server from outside, so these requests go
 * straight to the Apache next to it. WordPress picks up filters that are
 * registered this way before it loads.
 */
$GLOBALS['wp_filter']['pre_http_request'][10]['keelhost_loopback'] = array(
	'accepted_args' => 3,
	'function'      => static function ( $response, $args, $url ) {
		$home = wp_parse_url( home_url() );
		$to   = wp_parse_url( $url );
		if ( false !== $response || ! isset( $home['host'], $to['host'] )
			|| 0 !== strcasecmp( $home['host'], $to['host'] )
			|| ( $home['port'] ?? null ) !== ( $to['port'] ?? null ) ) {
			return $response;
		}
		$headers = $args['headers'] ?? array();
		if ( ! is_array( $headers ) ) {
			$headers = WP_Http::processHeaders( $headers )['headers'];
		}
		$headers['Host']              = $to['host'] . ( isset( $to['port'] ) ? ':' . $to['port'] : '' );
		$headers['X-Forwarded-Proto'] = $to['scheme'] ?? 'https';
		$path = ( $to['path'] ?? '/' ) . ( isset( $to['query'] ) ? '?' . $to['query'] : '' );
		$left = (int) ( $args['redirection'] ?? 0 );
		$here = array_merge( $args, array( 'headers' => $headers, 'redirection' => 0 ) );
		$got  = wp_remote_request( 'http://127.0.0.1:8080' . $path, $here );
		$next = wp_remote_retrieve_header( $got, 'location' );
		if ( ! is_string( $next ) || '' === $next || $left < 1 ) {
			return $got;
		}
		// Another address of the site comes through here again.
		$args['redirection'] = $left - 1;
		return wp_remote_get( WP_Http::make_absolute_url( $next, $url ), $args );
	},
);
