import Echo from 'laravel-echo';
import Pusher from 'pusher-js';
import { csrfHeaders } from './csrf';

window.Pusher = Pusher;

export function createPortalEcho() {
    const key = import.meta.env.VITE_REVERB_APP_KEY;

    if (!key) {
        return null;
    }

    return new Echo({
        broadcaster: 'reverb',
        authEndpoint: '/api/broadcasting/auth',
        key,
        wsHost: import.meta.env.VITE_REVERB_HOST || window.location.hostname,
        wsPort: import.meta.env.VITE_REVERB_PORT || window.location.port || 80,
        wssPort: import.meta.env.VITE_REVERB_PORT || window.location.port || 443,
        forceTLS: (import.meta.env.VITE_REVERB_SCHEME || window.location.protocol.slice(0, -1)) === 'https',
        enabledTransports: ['ws', 'wss'],
        auth: {
            headers: {
                Accept: 'application/json',
                ...csrfHeaders(),
            },
        },
    });
}
