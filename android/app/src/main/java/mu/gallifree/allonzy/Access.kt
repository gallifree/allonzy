// From Unchained Droid (Elevated.kt). Copyright (C) 2026 Gallifree
// SPDX-License-Identifier: GPL-3.0-only

package mu.gallifree.allonzy

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.provider.Settings
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import java.io.File
import java.math.BigInteger
import java.net.InetAddress
import java.net.NetworkInterface
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.KeyPairGenerator
import java.security.interfaces.RSAPublicKey
import java.util.Base64
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * Mouse and keyboard access without root: the app pairs with the Wireless debugging of this device
 * once, and starts a helper with adb's rights through it. The protocol is in
 * `crates/allonzy-android`; this is what needs Android: the key, the ports and the notification.
 */
object Access {
    private const val PAIRING = "_adb-tls-pairing._tcp"
    private const val CONNECT = "_adb-tls-connect._tcp"
    private const val CHANNEL = "access"
    private const val NOTIFICATION = 2
    private const val KEY_CODE = "code"
    private const val KEY_PORT = "port"

    /** Opens the settings, and asks for the code in a notification once Android shows one. */
    fun setUp(context: Context) {
        context.startActivity(Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        notify(context, context.getString(R.string.waiting_for_pairing))
        thread {
            ensureKey(context)
            val port = findPort(context, PAIRING, 300)
            if (port == null) notify(context, context.getString(R.string.pairing_timeout))
            else notify(context, context.getString(R.string.type_code), port)
        }
    }

    class CodeReceiver : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val input = RemoteInput.getResultsFromIntent(intent)?.getCharSequence(KEY_CODE) ?: return
            val port = intent.getIntExtra(KEY_PORT, 0)
            val pending = goAsync()
            thread {
                notify(context, context.getString(R.string.pairing))
                val error = Native.pair(port, input.filter(Char::isDigit).toString())
                pending.finish()
                if (error.isEmpty()) startHelper(context)
                else notify(context, context.getString(R.string.pairing_failed, error), port)
            }
        }
    }

    fun start(context: Context) {
        thread { startHelper(context) }
    }

    private fun startHelper(context: Context) {
        Native.message(context.getString(R.string.starting))
        val port = findPort(context, CONNECT, 10)
        val error = if (port == null) context.getString(R.string.no_wireless_debugging) else Native.startHelper(port)
        Native.message(error)
        notify(context, error.ifEmpty { context.getString(R.string.access_ready) })
    }

    /** An RSA key: PKCS#8 for Rust, and the line adb uses for public keys. */
    private fun ensureKey(context: Context) {
        val private = File(context.filesDir, "adb_key.pk8")
        val public = File(context.filesDir, "adb_key.pub")
        if (private.exists() && public.exists()) return
        val pair = KeyPairGenerator.getInstance("RSA").apply { initialize(2048) }.generateKeyPair()
        public.writeText(adbPublicKey(pair.public as RSAPublicKey) + " allonzy@${Build.MODEL.replace(' ', '_')}")
        private.writeBytes(pair.private.encoded)
    }

    /** adb's RSAPublicKey struct: size, n0inv, n and R² mod n as little-endian words, exponent. */
    private fun adbPublicKey(key: RSAPublicKey): String {
        val n = key.modulus
        val words = 64
        val r32 = BigInteger.ONE.shiftLeft(32)
        val out = ByteBuffer.allocate(4 * (3 + 2 * words)).order(ByteOrder.LITTLE_ENDIAN)
        out.putInt(words)
        out.putInt(n.mod(r32).modInverse(r32).negate().mod(r32).toInt())
        fun putWords(v: BigInteger) = (0 until words).forEach { out.putInt(v.shiftRight(32 * it).mod(r32).toInt()) }
        putWords(n)
        putWords(BigInteger.ONE.shiftLeft(4096).mod(n))
        out.putInt(key.publicExponent.toInt())
        return Base64.getEncoder().encodeToString(out.array())
    }

    /** Port of an adb service of this device (others in the network have them, too). */
    private fun findPort(context: Context, type: String, timeoutSeconds: Long): Int? {
        val nsd = context.getSystemService(NsdManager::class.java)
        val mine = NetworkInterface.getNetworkInterfaces().toList().flatMap { it.inetAddresses.toList() }.toSet()
        val done = CountDownLatch(1)
        var port: Int? = null
        fun found(addresses: List<InetAddress>, foundPort: Int) {
            if (addresses.any { it in mine }) {
                port = foundPort
                done.countDown()
            }
        }
        val callbacks = ArrayList<NsdManager.ServiceInfoCallback>()
        val discovery = object : NsdManager.DiscoveryListener {
            override fun onServiceFound(info: NsdServiceInfo) {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return resolve(info)
                val callback = object : NsdManager.ServiceInfoCallback {
                    override fun onServiceUpdated(info: NsdServiceInfo) = found(info.hostAddresses, info.port)
                    override fun onServiceInfoCallbackRegistrationFailed(errorCode: Int) {}
                    override fun onServiceLost() {}
                    override fun onServiceInfoCallbackUnregistered() {}
                }
                synchronized(callbacks) { callbacks.add(callback) }
                nsd.registerServiceInfoCallback(info, context.mainExecutor, callback)
            }

            /** Android 13 */
            @Suppress("DEPRECATION")
            private fun resolve(info: NsdServiceInfo) {
                nsd.resolveService(info, object : NsdManager.ResolveListener {
                    override fun onServiceResolved(info: NsdServiceInfo) = found(listOf(info.host), info.port)
                    override fun onResolveFailed(info: NsdServiceInfo, errorCode: Int) {
                        // only resolves one at a time
                        if (errorCode == NsdManager.FAILURE_ALREADY_ACTIVE && done.count > 0) {
                            Thread.sleep(200)
                            resolve(info)
                        }
                    }
                })
            }

            override fun onDiscoveryStarted(serviceType: String) {}
            override fun onDiscoveryStopped(serviceType: String) {}
            override fun onServiceLost(info: NsdServiceInfo) {}
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) = done.countDown()
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {}
        }
        nsd.discoverServices(type, NsdManager.PROTOCOL_DNS_SD, discovery)
        done.await(timeoutSeconds, TimeUnit.SECONDS)
        runCatching { nsd.stopServiceDiscovery(discovery) }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) synchronized(callbacks) {
            callbacks.forEach { runCatching { nsd.unregisterServiceInfoCallback(it) } }
        }
        return port
    }

    /** `pairingPort`: lets the user type the code. */
    private fun notify(context: Context, text: String, pairingPort: Int? = null) {
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel(CHANNEL, context.getString(R.string.access), NotificationManager.IMPORTANCE_HIGH))
        val open = PendingIntent.getActivity(context, 0, Intent(context, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val builder = NotificationCompat.Builder(context, CHANNEL)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(context.getString(R.string.access))
            .setContentText(text)
            .setStyle(NotificationCompat.BigTextStyle().bigText(text))
            .setContentIntent(open)
        if (pairingPort != null) {
            val input = RemoteInput.Builder(KEY_CODE).setLabel(context.getString(R.string.code)).build()
            val intent = Intent(context, CodeReceiver::class.java).putExtra(KEY_PORT, pairingPort)
            // Android adds the code to this intent
            val reply = PendingIntent.getBroadcast(context, 1, intent, PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
            builder.addAction(NotificationCompat.Action.Builder(0, context.getString(R.string.enter_code), reply).addRemoteInput(input).build())
        }
        manager.notify(NOTIFICATION, builder.build())
    }
}
