package app.hopdesk

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * The key that seals this phone's identity. It is kept in a file, sealed in
 * turn by a key that never leaves the phone's key store.
 */
object Secret {
    private const val NAME = "hopdesk"
    private const val NONCE = 12

    fun get(context: Context): ByteArray {
        val file = File(context.noBackupFilesDir, "key")
        if (file.exists()) {
            val sealed = file.readBytes()
            val open = cipher()
            val nonce = GCMParameterSpec(128, sealed, 0, NONCE)
            open.init(Cipher.DECRYPT_MODE, master(), nonce)
            return open.doFinal(sealed, NONCE, sealed.size - NONCE)
        }
        val key = ByteArray(32).also { SecureRandom().nextBytes(it) }
        val seal = cipher().apply { init(Cipher.ENCRYPT_MODE, master()) }
        val new = File(file.path + ".new")
        new.outputStream().use {
            it.write(seal.iv + seal.doFinal(key))
            it.fd.sync()
        }
        check(new.renameTo(file)) { "the key was not saved" }
        return key
    }

    private fun cipher() = Cipher.getInstance("AES/GCM/NoPadding")

    private fun master(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(NAME, null) as SecretKey?)?.let { return it }
        val uses = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        val spec = KeyGenParameterSpec.Builder(NAME, uses)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        val maker = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        return maker.apply { init(spec) }.generateKey()
    }
}
